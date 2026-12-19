mod model;
mod mqtt;

use axum::{
    Json, Router,
    extract::{ConnectInfo, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, Response},
    routing::get,
};
use model::Monitor;
use serde::Deserialize;
use std::{env, fs, net::SocketAddr, sync::Arc};
use tokio::{net::TcpListener, sync::RwLock};

type Shared = Arc<RwLock<Monitor>>;

#[derive(Deserialize)]
struct Options {
    base_topic: String,
    #[serde(default)]
    shelly_prefixes: Vec<String>,
}

impl Options {
    fn valid(&self) -> bool {
        let valid_path = |s: &str| {
            s.len() <= 128
                && !s.contains(['+', '#', '\0'])
                && !s.starts_with('$')
                && s.split('/').all(|segment| !segment.trim().is_empty())
        };
        valid_path(&self.base_topic)
            && self.shelly_prefixes.len() <= 64
            && self
                .shelly_prefixes
                .iter()
                .all(|s| valid_path(s) && s.split('/').next() != self.base_topic.split('/').next())
    }
}

async fn ingress(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: Next,
) -> Result<Response, StatusCode> {
    // Home Assistant Ingress forwards authenticated requests from the Supervisor.
    if peer.ip() != std::net::Ipv4Addr::new(172, 30, 32, 2) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(next.run(request).await)
}

async fn snapshot(State(state): State<Shared>) -> Json<serde_json::Value> {
    Json(state.read().await.snapshot())
}

fn demo(options: &Options) -> Monitor {
    let mut model = Monitor::default();
    model.demo = true;
    for (topic, body) in [
        (
            "bridge/devices",
            r#"[{"friendly_name":"Atrium","definition":{"model":"PS-S04D","vendor":"Aqara"}},{"friendly_name":"Werkplaats","definition":{"model":"PS-S04D","vendor":"Aqara"}},{"friendly_name":"Leeslamp","definition":{"model":"RB 267","vendor":"Innr"}},{"friendly_name":"Bureaublad","definition":{"model":"S4DM-0A101WWL","vendor":"Shelly"}}]"#,
        ),
        (
            "Atrium",
            r#"{"presence":true,"pir_detection":false,"temperature":20.4,"humidity":54,"illuminance":43,"battery":91,"presence_detection_options":"both","motion_sensitivity":"medium","absence_delay_timer":15,"pir_detection_interval":5,"detection_range":65535}"#,
        ),
        (
            "Werkplaats",
            r#"{"presence":false,"illuminance":198,"humidity":48,"battery":83,"temperature":19.2,"pir_detection_interval":15}"#,
        ),
        (
            "Leeslamp",
            r#"{"state":"ON","brightness":158,"linkquality":121}"#,
        ),
        ("Bureaublad", r#"{"state":"OFF","power":0}"#),
    ] {
        model.observe(
            options,
            &format!("{}/{topic}", options.base_topic),
            body.as_bytes(),
            true,
        );
    }
    model
}

#[tokio::main(worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [mode] = args.as_slice() else {
        return Err("Use --demo, --local or --home-assistant".into());
    };
    let ha = mode == "--home-assistant";
    let options = match mode.as_str() {
        "--home-assistant" => serde_json::from_slice(&fs::read("/data/options.json")?)?,
        "--demo" | "--local" => Options {
            base_topic: env::var("BIFROST_BASE_TOPIC").unwrap_or_else(|_| "zigbee2mqtt".into()),
            shelly_prefixes: env::var("BIFROST_SHELLY_PREFIXES")
                .ok()
                .map(|s| s.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
        },
        _ => return Err("Use --demo, --local or --home-assistant".into()),
    };
    if !options.valid() {
        return Err("Invalid MQTT topic configuration".into());
    }
    let is_demo = mode == "--demo";
    let state = Arc::new(RwLock::new(if is_demo {
        demo(&options)
    } else {
        Monitor::default()
    }));
    let address = if ha {
        SocketAddr::from(([0, 0, 0, 0], 8099))
    } else {
        let port = env::var("BIFROST_PORT")
            .unwrap_or_else(|_| "8099".into())
            .parse()?;
        SocketAddr::from(([127, 0, 0, 1], port))
    };
    let listener = TcpListener::bind(address).await?;
    if !is_demo {
        tokio::spawn(mqtt::listen(options, ha, state.clone()));
    }
    let mut app = Router::new()
        .route("/", get(||async { Html(include_str!("index.html")) }))
        .route("/api/snapshot", get(snapshot))
        .route("/health", get(||async { "ok" }))
        .layer(middleware::map_response(|mut response: Response| async move {
            response.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'"
            ));
            response
        }))
        .with_state(state);
    if ha {
        app = app.layer(middleware::from_fn(ingress));
    }
    println!("BIFROST {mode} · http://{}", listener.local_addr()?);
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn options() -> Options {
        Options {
            base_topic: "lab/zigbee".into(),
            shelly_prefixes: vec!["relay".into()],
        }
    }

    #[test]
    fn rejects_wildcards_and_overlapping_namespaces() {
        for invalid in ["", "+", "lab/#", "$SYS", "a//b", "relay", "relay/one"] {
            let config = Options {
                base_topic: invalid.into(),
                ..options()
            };
            assert!(!config.valid(), "{invalid}");
        }
        assert!(options().valid());
    }

    #[test]
    fn retained_readings_do_not_count_as_live_or_override_presence_with_pir() {
        let options = options();
        let mut monitor = Monitor::default();
        monitor.observe(&options, "lab/zigbee/bridge/devices",
            br#"[{"type":"Coordinator","friendly_name":"Coordinator"},{"friendly_name":"Room","model_id":"lumi.sensor_occupy.agl8","definition":null}]"#,true);
        monitor.observe(&options,"lab/zigbee/Room",br#"{"presence":true,"pir_detection":false,"detection_range":2047,"ignored":"private"}"#,true);
        monitor.observe(
            &options,
            "lab/zigbee/Room/set",
            br#"{"presence":false}"#,
            false,
        );
        monitor.observe(&options, "lab/zigbee/Room", b"malformed", false);
        monitor.observe(&options, "lab/zigbee/bridge/devices", b"malformed", true);
        let state = monitor.snapshot();
        assert_eq!(state["zigbee"], 1);
        assert!(state["devices"][0]["age"].is_null());
        assert_eq!(state["updates"], 0);
        let fp = &state["devices"][0]["reading"];
        assert_eq!(fp["category"], "FP300");
        assert_eq!(
            fp["values"],
            json!({"presence":true,"pir_detection":false,"detection_range":2047})
        );
        monitor.observe(&options, "lab/zigbee/Room", br#"{"battery":62}"#, false);
        assert_eq!(
            monitor.snapshot()["devices"][0]["reading"]["values"]["presence"],
            true
        );
        monitor.observe(&options, "lab/zigbee/bridge/devices", b"[]", true);
        assert_eq!(monitor.snapshot()["zigbee"], 0);
    }

    #[test]
    fn shelly_reports_are_opt_in_and_limited_to_measurements() {
        let mut monitor = Monitor::default();
        for path in [
            "other/status/switch:0",
            "relay/rpc",
            "relay/status/switch:0",
            "relay/status/cloud:0",
        ] {
            monitor.observe(
                &options(),
                path,
                br#"{"output":true,"apower":7.5,"wifi":{"ssid":"private"}}"#,
                false,
            );
        }
        let state = monitor.snapshot();
        assert_eq!(state["updates"], 1);
        assert_eq!(
            state["devices"][0]["reading"]["values"],
            json!({"state":true,"power":7.5})
        );
    }

    #[test]
    fn demo_never_claims_a_live_connection() {
        let state = demo(&options()).snapshot();
        assert_eq!(state["demo"], true);
        assert_eq!(state["connected"], false);
        assert_eq!(state["updates"], 0);
    }
}
