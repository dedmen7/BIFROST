use bytes::BytesMut;
use rumqttc::{ConnAck, ConnectReturnCode, Packet, Publish, QoS, SubAck, SubscribeReasonCode};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn send(stream: &mut TcpStream, packet: Packet) {
    let mut buffer = BytesMut::new();
    packet.write(&mut buffer, 4096).unwrap();
    stream.write_all(&buffer).await.unwrap();
}

async fn receive(stream: &mut TcpStream) -> Packet {
    let mut buffer = BytesMut::new();
    loop {
        assert_ne!(stream.read_buf(&mut buffer).await.unwrap(), 0);
        let mut copy = buffer.clone();
        if let Ok(packet) = Packet::read(&mut copy, 4096) {
            assert!(copy.is_empty(), "unexpected extra MQTT traffic");
            return packet;
        }
    }
}

#[tokio::test]
async fn subscribes_without_publishing_even_after_reconnect() {
    timeout(Duration::from_secs(12), exercise_reconnect())
        .await
        .unwrap();
}

async fn exercise_reconnect() {
    let broker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut app = Running(
        Command::new(env!("CARGO_BIN_EXE_bifrost"))
            .arg("--local")
            .env_clear()
            .env(
                "BIFROST_MQTT_PORT",
                broker.local_addr().unwrap().port().to_string(),
            )
            .env("BIFROST_PORT", "0")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let line = BufReader::new(app.0.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    let url = format!("{}/api/snapshot", line.split_whitespace().last().unwrap());
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut previous = String::new();
    for _ in 0..2 {
        let (mut socket, _) = broker.accept().await.unwrap();
        let Packet::Connect(hello) = receive(&mut socket).await else {
            panic!("expected CONNECT")
        };
        assert!(hello.clean_session && hello.last_will.is_none());
        assert_ne!(previous, hello.client_id);
        previous = hello.client_id;
        send(
            &mut socket,
            Packet::ConnAck(ConnAck::new(ConnectReturnCode::Success, false)),
        )
        .await;
        let Packet::Subscribe(sub) = receive(&mut socket).await else {
            panic!("expected SUBSCRIBE")
        };
        assert_eq!(
            sub.filters
                .iter()
                .map(|f| f.path.as_str())
                .collect::<Vec<_>>(),
            [
                "zigbee2mqtt/bridge/devices",
                "zigbee2mqtt/bridge/state",
                "zigbee2mqtt/+",
                "zigbee2mqtt/+/availability"
            ]
        );
        send(
            &mut socket,
            Packet::SubAck(SubAck::new(
                sub.pkid,
                vec![SubscribeReasonCode::Success(QoS::AtMostOnce); 4],
            )),
        )
        .await;
        for (topic, payload) in [
            (
                "bridge/devices",
                r#"[{"friendly_name":"Lamp","definition":{"vendor":"Innr","model":"RB 267"}}]"#,
            ),
            ("bridge/state", r#"{"state":"online"}"#),
            ("Lamp/availability", "online"),
            ("Lamp", r#"{"state":"ON","brightness":110}"#),
        ] {
            send(
                &mut socket,
                Packet::Publish(Publish::new(
                    format!("zigbee2mqtt/{topic}"),
                    QoS::AtMostOnce,
                    payload,
                )),
            )
            .await;
        }
        loop {
            let state = client
                .get(&url)
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            if state["devices"][0]["reading"]["availability"] == true && state["bridge"] == true {
                assert_eq!(state["connected"], true);
                assert_eq!(state["devices"][0]["reading"]["values"]["brightness"], 110);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(client.post(&url).send().await.unwrap().status(), 405);
        assert!(
            timeout(Duration::from_millis(150), socket.read_u8())
                .await
                .is_err(),
            "observer sent unsolicited traffic"
        );
        drop(socket);
        loop {
            let state = client
                .get(&url)
                .send()
                .await
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            if state["connected"] == false {
                assert!(state["devices"][0]["reading"]["availability"].is_null());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}
