//! obs-websocket v5 protocol framing.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RPC_VERSION: u32 = 1;
pub const ALL_SUBSCRIPTIONS: u64 = 2047;

#[derive(Serialize, Deserialize)]
struct RawEnvelope {
    op: u32,
    d: Value,
}

macro_rules! obs_messages {
    ($( $op:literal => $var:ident ),*) => {
        #[derive(Clone, Debug, PartialEq)]
        pub enum Message { $( $var($var), )* }
        impl Serialize for Message {
            fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
                let (op, d) = match self { $( Self::$var(v) => ($op, serde_json::to_value(v)), )* };
                RawEnvelope { op, d: d.map_err(serde::ser::Error::custom)? }.serialize(ser)
            }
        }
        impl<'de> Deserialize<'de> for Message {
            fn deserialize<D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
                let RawEnvelope { op, d } = RawEnvelope::deserialize(de)?;
                let r = match op {
                    $( $op => serde_json::from_value(d).map(Self::$var), )*
                    o => return Err(serde::de::Error::custom(format!("unsupported op code: {o}"))),
                };
                r.map_err(serde::de::Error::custom)
            }
        }
    };
}
obs_messages!(0 => Hello, 1 => Identify, 2 => Identified, 5 => Event, 6 => Request, 7 => RequestResponse);

macro_rules! dto {
    ($( $(#[$sa:meta])* struct $n:ident { $( $(#[$fa:meta])* $f:ident : $t:ty ),* } )*) => {
        $( #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)] $(#[$sa])* pub struct $n { $( $(#[$fa])* pub $f: $t, )* } )*
    };
}

dto! {
    #[serde(rename_all = "camelCase")]
    struct Hello { obs_web_socket_version: String, rpc_version: u32, authentication: Option<HelloAuth> }
    struct HelloAuth { challenge: String, salt: String }
    #[serde(rename_all = "camelCase")]
    struct Identify {
        rpc_version: u32,
        #[serde(skip_serializing_if = "Option::is_none")] authentication: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")] event_subscriptions: Option<u64>
    }
    #[serde(rename_all = "camelCase")]
    struct Identified { negotiated_rpc_version: u32 }
    #[serde(rename_all = "camelCase")]
    struct Event { event_type: String, event_intent: Option<u64>, #[serde(default)] event_data: Value }
    #[serde(rename_all = "camelCase")]
    struct Request { request_type: String, request_id: String, #[serde(skip_serializing_if = "Option::is_none")] request_data: Option<Value> }
    #[serde(rename_all = "camelCase")]
    struct RequestResponse {
        request_type: String, request_id: String, request_status: RequestStatus,
        #[serde(skip_serializing_if = "Option::is_none")] response_data: Option<Value>
    }
    struct RequestStatus { result: bool, code: u32, comment: Option<String> }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_framing_serde() {
        let h = r#"{"op":0,"d":{"obsWebSocketVersion":"5.5.0","rpcVersion":1,"authentication":{"challenge":"ch1","salt":"s1"}}}"#;
        let Ok(Message::Hello(x)) = serde_json::from_str::<Message>(h) else {
            panic!()
        };
        let a = HelloAuth {
            challenge: "ch1".into(),
            salt: "s1".into(),
        };
        assert!(
            x.obs_web_socket_version == "5.5.0"
                && x.rpc_version == 1
                && x.authentication == Some(a)
        );
        let id = Identify {
            rpc_version: 1,
            authentication: Some("auth123".into()),
            event_subscriptions: Some(ALL_SUBSCRIPTIONS),
        };
        let s = serde_json::to_string(&Message::Identify(id)).unwrap();
        assert!(s.contains(r#""op":1"#) && s.contains(r#""authentication":"auth123""#));
        let ev = r#"{"op":5,"d":{"eventType":"CurrentProgramSceneChanged","eventIntent":4,"eventData":{"sceneName":"Gameplay"}}}"#;
        let Ok(Message::Event(e)) = serde_json::from_str::<Message>(ev) else {
            panic!()
        };
        assert!(
            e.event_type == "CurrentProgramSceneChanged" && e.event_data["sceneName"] == "Gameplay"
        );
    }
}
