use base64::Engine;
use gpui::TestAppContext;
use serde_json::{Value, json};

use super::*;
use crate::workbench::variable_menu::tests::{respond, sent_request, stopped_session};

fn ranged(session_id: &str, reference: &str, query: &str) -> Value {
    let mut uri = memory_uri(session_id, reference);
    uri["query"] = json!(query);
    uri
}

#[test]
fn a_memory_uri_round_trips_and_rejects_bad_ranges() {
    let uri = ranged("s", "0x10/a b", "?range=16:32");
    assert_eq!(uri["path"], "/0x10%2Fa%20b/memory.bin");
    assert_eq!(parse_memory_uri(&uri), Ok(MemoryResource { session_id: "s".into(), memory_reference: "0x10/a b".into(), range: Some((16, 32)) }));
    assert_eq!(parse_memory_uri(&ranged("s", "r", "")).map(|memory| memory.range), Ok(None));
    for query in ["?range=32:16", "?range=0:16777217", "?range=9007199254740992:9007199254740992", "?range=0:99999999999999999999999"] {
        assert!(parse_memory_uri(&ranged("s", "r", query)).is_err(), "{query} is refused");
    }
    assert!(parse_memory_uri(&ranged("s", "", "?range=0:1")).is_err(), "no memory reference");
    assert!(parse_memory_uri(&json!({ "scheme": "file", "path": "/r/memory.bin" })).is_err());
}

/// debugModel.ts `MemoryRegion.read` through debugMemory.ts `read`: the file ends at the first unreadable byte,
/// short data reads as zeros and extra data is dropped.
#[test]
fn memory_bytes_end_at_the_first_unreadable_byte() {
    let data = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    assert_eq!(memory_bytes(&json!({ "address": "0x0", "data": data(&[1, 2, 3, 4, 5]) }), 4), Ok(vec![1, 2, 3, 4]));
    assert_eq!(memory_bytes(&json!({ "address": "0x0", "data": data(&[1, 2]) }), 4), Ok(vec![1, 2, 0, 0]));
    assert_eq!(memory_bytes(&json!({ "address": "0x0", "data": data(&[1, 2, 3, 4]), "unreadableBytes": 3 }), 4), Ok(vec![1]));
    assert_eq!(memory_bytes(&json!({ "address": "0x0", "data": data(&[1]), "unreadableBytes": 99999999999u64 }), 2), Ok(vec![]));
    assert_eq!(memory_bytes(&json!({ "address": "0x0", "data": "", "unreadableBytes": 2 }), 2), Ok(vec![]));
    assert!(memory_bytes(&json!({ "address": "0x0", "data": "!!" }), 2).is_err());
}

fn request(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, args: Vec<Value>) -> Outcome {
    workbench.update_in(cx, |workbench, _, cx| workbench.debug_memory_request(&args, cx))
}

fn settled(outcome: Outcome) -> Result<Value, Value> {
    match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(mut receiver) => receiver.try_recv().unwrap().expect("answered"),
    }
}

/// debugMemory.ts `stat`, `readFile` and `writeFile` over the adapter's `readMemory` and `writeMemory`.
#[gpui::test]
fn the_memory_provider_reads_and_writes_through_the_adapter(cx: &mut TestAppContext) {
    let (workbench, cx, host) = stopped_session(cx, json!({ "supportsReadMemoryRequest": true }));
    let uri = ranged("s", "0x10", "?range=4:8");
    assert_eq!(settled(request(&workbench, cx, vec![json!("stat"), uri.clone()])), Ok(json!({ "readonly": true })));

    let read = request(&workbench, cx, vec![json!("readFile"), uri.clone()]);
    cx.run_until_parked();
    let sent = sent_request(&host, "readMemory");
    assert_eq!(sent["arguments"], json!({ "memoryReference": "0x10", "offset": 4, "count": 4 }));
    respond(&workbench, cx, &sent, true, json!({ "address": "0x14", "data": "AQID" }));
    assert_eq!(settled(read), Ok(json!([1, 2, 3, 0])));

    let refused = settled(request(&workbench, cx, vec![json!("writeFile"), uri.clone(), json!([9])])).unwrap_err();
    assert_eq!(refused["name"], "NoPermissions (FileSystemError)");
    workbench.update_in(cx, |workbench, _, _| workbench.debug.sessions[0].capabilities["supportsWriteMemoryRequest"] = json!(true));
    let write = request(&workbench, cx, vec![json!("writeFile"), uri.clone(), json!([9, 8])]);
    cx.run_until_parked();
    let sent = sent_request(&host, "writeMemory");
    assert_eq!(sent["arguments"], json!({ "memoryReference": "0x10", "offset": 4, "data": "CQg=", "allowPartial": true }));
    respond(&workbench, cx, &sent, true, json!({}));
    assert_eq!(settled(write), Ok(Value::Null));

    let unknown = settled(request(&workbench, cx, vec![json!("readFile"), ranged("other", "0x10", "?range=0:1")])).unwrap_err();
    assert_eq!(unknown["name"], "EntryNotFound (FileSystemError)");
    let unranged = settled(request(&workbench, cx, vec![json!("readFile"), ranged("s", "0x10", "")])).unwrap_err();
    assert_eq!(unranged["message"], "Range must be present to read a file");
}

/// debugMemory.ts `watch`: running the session deletes its open memory, a `memory` event changes it.
#[gpui::test]
fn the_session_reports_its_memory_changes(cx: &mut TestAppContext) {
    let (workbench, cx, host) = stopped_session(cx, json!({ "supportsReadMemoryRequest": true }));
    let resource = memory_uri("s", "0x10");
    let events = |host: &std::sync::mpsc::Receiver<crate::host_sync::HostMessage>| host.try_iter().filter(|message| message.method == "$onFileEvent").map(|message| message.args[0].clone()).collect::<Vec<_>>();
    workbench.update_in(cx, |workbench, _, _| {
        workbench.debug.memory_resources.push(resource.clone());
        workbench.debug_memory_session_changed("s", Some("0x99"));
    });
    assert!(events(&host).is_empty(), "another reference's event changes nothing");
    workbench.update_in(cx, |workbench, _, _| workbench.debug_memory_session_changed("s", Some("0x10")));
    assert_eq!(events(&host), [json!({ "created": [], "changed": [resource.clone()], "deleted": [] })]);
    workbench.update_in(cx, |workbench, _, _| {
        workbench.debug.sessions[0].continue_threads(None);
        workbench.debug_memory_session_changed("s", None);
    });
    assert_eq!(events(&host), [json!({ "created": [], "changed": [], "deleted": [resource] })]);
    assert!(workbench.read_with(cx, |workbench, _| workbench.debug.memory_resources.is_empty()));
}
