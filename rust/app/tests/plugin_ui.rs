use buddy_plugin_api::{PROTOCOL, Request, receive, request};
use eframe::egui::{Pos2, RawInput, Rect, vec2};
use std::process::{Command, Stdio};

#[test]
fn embedded_dota_ui_process_draws_real_frames_without_the_recorder() {
    let isolated = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dk2b"))
        .args(["--buddy-plugin-ui", "--offline", "--data-dir"])
        .arg(isolated.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    for (i, (width, height)) in [(640., 480.), (1280., 720.)].into_iter().enumerate() {
        request(
            &mut input,
            &Request::Render {
                protocol: PROTOCOL,
                input: RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        let frame = receive(&mut output).unwrap();
        assert_eq!(frame.protocol, PROTOCOL);
        assert!(!frame.meshes.is_empty());
        if i == 0 {
            assert!(!frame.textures.set.is_empty());
        }
    }
    request(&mut input, &Request::Exit).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    assert!(!isolated.path().join("matches.sqlite3").exists());
    assert!(!isolated.path().join("daemon.log").exists());
}

/// A separately received recording can be viewed through the native process
/// protocol without a recorder, personal archive database or network action.
#[test]
fn embedded_dota_share_opens_actual_validated_archive_without_recorder() {
    let inbox = tempfile::tempdir().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let path = inbox.path().join("received.dotamatch");
    let report:dk2b_report_types::Report=serde_json::from_value(serde_json::json!({"version":1,"game_id":"dota2","id":"00000000-0000-0000-0000-000000000001","agent_version":"test","nickname":"","comment":"","created_ms":0,"summary":{"dota_match_id":"42","hero":"sniper","mode":"All Pick","result":"Win","first_seen":0,"last_seen":1000},"cursor":{"packet_id":1,"requested_clock":30.},"packets":[{"id":1,"session_id":1,"received_ms":0,"clock":30.,"raw":{"hero":{"name":"npc_dota_hero_sniper","alive":true},"player":{"gold":100,"kills":5,"deaths":1,"assists":2}}},{"id":2,"session_id":1,"received_ms":1000,"clock":31.,"raw":{"hero":{"name":"npc_dota_hero_sniper","alive":true},"player":{"gold":101,"kills":6,"deaths":1,"assists":2}}}],"plans":[],"teammates":[],"chat":null,"timeline":{}})).unwrap();
    let bytes = dk2b_report_wire::encode(&report).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_dk2b"))
        .args(["--buddy-plugin-ui", "--buddy-open-share"])
        .arg(&path)
        .args(["--buddy-share-at", "1000"])
        .env("BUDDY_SHARE_INBOX", inbox.path())
        .env("DOKA_DATA_DIR", profile.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    for (width, height) in [(640., 480.), (1280., 720.)] {
        request(
            &mut input,
            &Request::Render {
                protocol: PROTOCOL,
                input: RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, height))),
                    ..Default::default()
                },
            },
        )
        .unwrap();
        let frame = receive(&mut output).unwrap();
        assert_eq!(frame.protocol, PROTOCOL);
        assert!(!frame.meshes.is_empty());
    }
    request(&mut input, &Request::Exit).unwrap();
    drop(input);
    assert!(child.wait().unwrap().success());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(!profile.path().join("matches.sqlite3").exists());
    assert!(!profile.path().join("daemon.log").exists());
}
