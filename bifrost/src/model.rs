use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Instant;

#[derive(Default, Deserialize)]
struct Definition {
    model: Option<String>,
    vendor: Option<String>,
}

#[derive(Deserialize)]
struct Device {
    friendly_name: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    model_id: Option<String>,
    definition: Option<Definition>,
}

#[derive(Default, Serialize)]
pub struct Reading {
    model: String,
    vendor: String,
    category: &'static str,
    availability: Option<bool>,
    #[serde(skip)]
    received: Option<Instant>,
    values: BTreeMap<String, Value>,
}

const FIELDS: &[&str] = &[
    "state",
    "brightness",
    "color_temp",
    "linkquality",
    "battery",
    "power",
    "presence",
    "pir_detection",
    "illuminance",
    "temperature",
    "humidity",
    "absence_delay_timer",
    "pir_detection_interval",
    "target_distance",
    "presence_detection_options",
    "motion_sensitivity",
    "detection_range",
    "ai_sensitivity_adaptive",
    "ai_interference_source_selfidentification",
    "light_sampling_period",
    "light_reporting_interval",
    "light_reporting_threshold",
    "humidity_reporting_interval",
    "humidity_reporting_threshold",
    "temp_reporting_interval",
    "temp_reporting_threshold",
    "temp_and_humidity_sampling_period",
];

#[derive(Default)]
pub struct Monitor {
    pub connected: bool,
    pub demo: bool,
    bridge: Option<bool>,
    zigbee: BTreeMap<String, Reading>,
    wifi: BTreeMap<String, Reading>,
    updates: u64,
}

impl Monitor {
    pub fn disconnected(&mut self) {
        self.connected = false;
        self.bridge = None;
        for device in self.zigbee.values_mut().chain(self.wifi.values_mut()) {
            device.availability = None;
        }
    }

    fn inventory(&mut self, payload: &[u8]) {
        let Ok(devices) = serde_json::from_slice::<Vec<Device>>(payload) else {
            return;
        };
        let mut next = BTreeMap::new();
        for device in devices {
            let name = device.friendly_name;
            if device.kind.as_deref() == Some("Coordinator")
                || name.is_empty()
                || name.contains('/')
            {
                continue;
            }
            let definition = device.definition.unwrap_or_default();
            let model = definition.model.or(device.model_id).unwrap_or_default();
            let vendor = definition.vendor.unwrap_or_default();
            let category = match model.as_str() {
                "PS-S04D" | "lumi.sensor_occupy.agl8" => "FP300",
                _ if vendor.eq_ignore_ascii_case("shelly") => "Shelly · Zigbee",
                _ => "Zigbee",
            };
            let old = self
                .zigbee
                .remove(&name)
                .filter(|item| item.model == model && item.vendor == vendor)
                .unwrap_or_default();
            next.insert(
                name,
                Reading {
                    model,
                    vendor,
                    category,
                    ..old
                },
            );
        }
        self.zigbee = next;
    }

    pub fn observe(
        &mut self,
        options: &crate::Options,
        topic: &str,
        payload: &[u8],
        retained: bool,
    ) {
        if let Some(rest) = topic
            .strip_prefix(&options.base_topic)
            .and_then(|s| s.strip_prefix('/'))
        {
            match rest {
                "bridge/devices" => self.inventory(payload),
                "bridge/state" => self.bridge = availability(payload),
                _ => {
                    if let Some(name) = rest.strip_suffix("/availability") {
                        if let Some(device) = self.zigbee.get_mut(name) {
                            device.availability = availability(payload);
                        }
                        return;
                    }
                    let Some(device) = self.zigbee.get_mut(rest) else {
                        return;
                    };
                    let Ok(Value::Object(fields)) = serde_json::from_slice(payload) else {
                        return;
                    };
                    for (key, value) in fields {
                        if FIELDS.contains(&key.as_str()) && scalar(&value) {
                            device.values.insert(key, value);
                        }
                    }
                    if !retained {
                        device.received = Some(Instant::now());
                        self.updates += 1;
                    }
                }
            }
            return;
        }
        let Some((prefix, channel)) = topic.rsplit_once("/status/") else {
            return;
        };
        if !options.shelly_prefixes.iter().any(|name| name == prefix) {
            return;
        }
        let Some((kind, index)) = channel.split_once(':') else {
            return;
        };
        if !matches!(kind, "switch" | "light" | "input") || index.parse::<u8>().is_err() {
            return;
        }
        let Ok(Value::Object(fields)) = serde_json::from_slice(payload) else {
            return;
        };
        let reading = self
            .wifi
            .entry(format!("{prefix} · {channel}"))
            .or_insert_with(|| Reading {
                category: "Shelly · MQTT",
                ..Reading::default()
            });
        for (key, field) in [
            ("output", "state"),
            ("state", "state"),
            ("brightness", "brightness"),
            ("apower", "power"),
        ] {
            if let Some(value) = fields.get(key).filter(|v| v.is_boolean() || v.is_number()) {
                reading.values.insert(field.into(), value.clone());
            }
        }
        if !retained {
            reading.received = Some(Instant::now());
            self.updates += 1;
        }
    }

    pub fn snapshot(&self) -> Value {
        let rows: Vec<_> = self
            .zigbee
            .iter()
            .chain(self.wifi.iter())
            .map(|(name, reading)| {
                serde_json::json!({
                    "name": name, "reading": reading,
                    "age": reading.received.map(|time|time.elapsed().as_secs()),
                })
            })
            .collect();
        serde_json::json!({
            "connected": self.connected, "demo": self.demo, "bridge": self.bridge,
            "updates": self.updates, "zigbee": self.zigbee.len(), "devices": rows
        })
    }
}

fn scalar(value: &Value) -> bool {
    value.is_number()
        || value.is_boolean()
        || value.is_null()
        || value.as_str().is_some_and(|s| {
            matches!(
                s,
                "ON" | "OFF"
                    | "OPEN"
                    | "CLOSE"
                    | "STOP"
                    | "both"
                    | "mmwave"
                    | "pir"
                    | "low"
                    | "medium"
                    | "high"
            )
        })
}

fn availability(payload: &[u8]) -> Option<bool> {
    let json = serde_json::from_slice::<Value>(payload).ok();
    let state = json
        .as_ref()
        .and_then(|v| v.get("state").unwrap_or(v).as_str())
        .or_else(|| std::str::from_utf8(payload).ok());
    match state {
        Some("online") => Some(true),
        Some("offline") => Some(false),
        _ => None,
    }
}
