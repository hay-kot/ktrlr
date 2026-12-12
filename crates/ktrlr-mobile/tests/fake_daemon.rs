//! A scripted daemon over an in-memory duplex. Each test waits on channels and replies, never on time.

use ktrlr_mobile::rpc::{Notices, RpcClient};
use ktrlr_mobile::transport::DuplexTransport;
use ktrlr_proto::{ErrorKind, RpcError, Topic, notification, reply};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

struct FakeDaemon {
    reader: BufReader<ReadHalf<DuplexStream>>,
    writer: WriteHalf<DuplexStream>,
}

impl FakeDaemon {
    async fn next_request(&mut self) -> Value {
        let mut line = String::new();
        assert!(self.reader.read_line(&mut line).await.unwrap() > 0, "the client closed the stream");
        serde_json::from_str(&line).unwrap()
    }

    async fn send(&mut self, message: Value) {
        let mut line = serde_json::to_vec(&message).unwrap();
        line.push(b'\n');
        self.writer.write_all(&line).await.unwrap();
    }

    async fn answer(&mut self, request: &Value, result: Result<Value, RpcError>) {
        self.send(reply(request["id"].clone(), result)).await;
    }
}

async fn start() -> (RpcClient, Notices, FakeDaemon) {
    let (transport, daemon) = DuplexTransport::pair();
    let (read, writer) = tokio::io::split(daemon);
    let (client, notices) = RpcClient::connect(transport).await.unwrap();
    (client, notices, FakeDaemon { reader: BufReader::new(read), writer })
}

#[tokio::test]
async fn replies_match_their_calls_when_they_arrive_out_of_order() {
    let (client, _notices, mut daemon) = start().await;
    let (first, second, ()) = tokio::join!(client.call("first", json!({})), client.call("second", json!({})), async {
        let a = daemon.next_request().await;
        let b = daemon.next_request().await;
        let (first, second) = if a["method"] == "first" { (a, b) } else { (b, a) };
        daemon.answer(&second, Ok(json!("two"))).await;
        daemon.answer(&first, Ok(json!("one"))).await;
    });
    assert_eq!(first.unwrap(), json!("one"));
    assert_eq!(second.unwrap(), json!("two"));
}

#[tokio::test]
async fn ids_increase_with_each_call() {
    let (client, _notices, mut daemon) = start().await;
    let (_, _, ids) = tokio::join!(client.call("a", json!({})), client.call("b", json!({})), async {
        let mut ids = Vec::new();
        for _ in 0..2 {
            let request = daemon.next_request().await;
            ids.push(request["id"].as_u64().unwrap());
            daemon.answer(&request, Ok(json!(null))).await;
        }
        ids
    });
    assert!(ids[0] < ids[1], "{ids:?}");
}

#[tokio::test]
async fn an_error_reply_keeps_its_kind() {
    let (client, _notices, mut daemon) = start().await;
    let (result, ()) = tokio::join!(client.call("session.show", json!({"id": "nope"})), async {
        let request = daemon.next_request().await;
        daemon.answer(&request, Err(RpcError::new(ErrorKind::NotFound, "no such session"))).await;
    });
    let error = result.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::NotFound);
    assert_eq!(error.message, "no such session");
}

#[tokio::test]
async fn notifications_reach_the_events_channel() {
    let (_client, mut notices, mut daemon) = start().await;
    daemon.send(notification("event", json!({"topic": "sessions", "seq": 4}))).await;
    daemon.send(notification("heartbeat", json!({}))).await;
    let event = notices.recv().await.unwrap();
    assert_eq!((event.method.as_str(), &event.params["seq"]), ("event", &json!(4)));
    assert_eq!(notices.recv().await.unwrap().method, "heartbeat");
}

#[tokio::test]
async fn pending_calls_fail_as_unavailable_when_the_stream_closes() {
    let (client, _notices, mut daemon) = start().await;
    let (result, ()) = tokio::join!(client.call("session.wait", json!({})), async {
        daemon.next_request().await;
        drop(daemon);
    });
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn a_call_after_the_stream_closed_fails_without_waiting() {
    let (client, mut notices, daemon) = start().await;
    drop(daemon);
    assert!(notices.recv().await.is_none(), "the events channel ends with the stream");
    assert_eq!(client.call("x", json!({})).await.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn hello_names_the_generation_and_subscribe_sends_its_topics() {
    let (client, _notices, mut daemon) = start().await;
    let (hello, ()) = tokio::join!(client.hello(), async {
        let request = daemon.next_request().await;
        assert_eq!(request["method"], "hello");
        assert_eq!(request["params"]["generation"], ktrlr_proto::GENERATION);
        let result = json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []});
        daemon.answer(&request, Ok(result)).await;
    });
    assert_eq!(hello.unwrap().version, "9.9.9");

    let (subscribed, ()) = tokio::join!(client.subscribe(vec![Topic::Sessions]), async {
        let request = daemon.next_request().await;
        assert_eq!(request["method"], "events.subscribe");
        assert_eq!(request["params"], json!({"topics": ["sessions"]}));
        daemon.answer(&request, Ok(json!({"seq": 7, "snapshot": {"machine": "local", "sessions": []}}))).await;
    });
    assert_eq!(subscribed.unwrap().seq, 7);
}
