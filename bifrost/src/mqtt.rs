use crate::{Options, Shared};
use rumqttc::{
    AsyncClient, Event, Incoming, MqttOptions, QoS, SubscribeFilter, SubscribeReasonCode,
};
use serde::Deserialize;
use std::{env, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
struct Service {
    data: Broker,
}

#[derive(Deserialize)]
struct Broker {
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
    #[serde(default)]
    ssl: bool,
}

impl Broker {
    async fn discover(home_assistant: bool) -> Option<Self> {
        if !home_assistant {
            return Some(Self {
                host: "127.0.0.1".into(),
                port: env::var("BIFROST_MQTT_PORT")
                    .unwrap_or_else(|_| "1883".into())
                    .parse()
                    .ok()?,
                username: env::var("BIFROST_MQTT_USER").ok(),
                password: env::var("BIFROST_MQTT_PASSWORD").ok(),
                ssl: false,
            });
        }
        let token = env::var("SUPERVISOR_TOKEN").ok()?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .ok()?;
        let response = client
            .get("http://supervisor/services/mqtt")
            .bearer_auth(token)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        Some(response.json::<Service>().await.ok()?.data)
    }
}

fn filters(options: &Options) -> Vec<SubscribeFilter> {
    let base = &options.base_topic;
    let zigbee = ["bridge/devices", "bridge/state", "+", "+/availability"]
        .map(|path| format!("{base}/{path}"));
    zigbee
        .into_iter()
        .chain(
            options
                .shelly_prefixes
                .iter()
                .map(|name| format!("{name}/status/+")),
        )
        .map(|name| SubscribeFilter::new(name, QoS::AtMostOnce))
        .collect()
}

async fn session(options: &Options, broker: Broker, monitor: &Shared) {
    if broker.ssl {
        eprintln!("TLS required by broker. Plaintext fallback disabled.");
        return;
    }
    let id = format!("bf-{}", &Uuid::new_v4().simple().to_string()[..20]);
    let mut mqtt = MqttOptions::new(id, broker.host, broker.port);
    mqtt.set_clean_session(true)
        .set_keep_alive(Duration::from_secs(30))
        .set_max_packet_size(8 * 1024 * 1024, 32 * 1024);
    if let Some(username) = broker.username {
        mqtt.set_credentials(username, broker.password.unwrap_or_default());
    }
    let (client, mut events) = AsyncClient::new(mqtt, 8);
    while let Ok(event) = events.poll().await {
        match event {
            Event::Incoming(Incoming::ConnAck(_)) => {
                if client.subscribe_many(filters(options)).await.is_err() {
                    break;
                }
            }
            Event::Incoming(Incoming::SubAck(ack)) => {
                if ack.return_codes.len() != 4 + options.shelly_prefixes.len()
                    || ack.return_codes.contains(&SubscribeReasonCode::Failure)
                {
                    break;
                }
                monitor.write().await.connected = true;
            }
            Event::Incoming(Incoming::Publish(packet)) => {
                monitor.write().await.observe(
                    options,
                    &packet.topic,
                    &packet.payload,
                    packet.retain,
                );
            }
            _ => {}
        }
    }
}

pub async fn listen(options: Options, home_assistant: bool, monitor: Shared) {
    let mut delay = 1;
    loop {
        if let Some(broker) = Broker::discover(home_assistant).await {
            session(&options, broker, &monitor).await;
        }
        {
            let mut state = monitor.write().await;
            if state.connected {
                delay = 1;
            }
            state.disconnected();
        }
        eprintln!("MQTT unavailable. Retrying in {delay}s.");
        tokio::time::sleep(Duration::from_secs(delay)).await;
        delay = (delay * 2).min(60);
    }
}
