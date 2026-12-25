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
