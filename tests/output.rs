mod common;

use std::sync::{Arc, Mutex};

use common::CliFixture;
use ri::output::Output;

#[test]
fn styled_output_contains_ansi_colors_when_enabled() {
    let output = Output::buffered(true, false);

    output
        .write("Installing \"hugo\"\n» Requested:\n✓ Done\n")
        .unwrap();

    assert_eq!(
        output.contents(),
        "\u{1b}[1;94mInstalling \"hugo\"\u{1b}[0m\n\u{1b}[96m» Requested:\u{1b}[0m\n\u{1b}[92m✓ Done\u{1b}[0m\n"
    );
}

#[test]
fn each_line_kind_has_its_color() {
    let section = Some("1;94");
    let cases = [
        ("Installing \"hugo\"", section),
        ("Cleaning \"hugo\"", section),
        ("Initializing release-installer", section),
        ("  Create Directory", section),
        ("  Downloading references", section),
        ("  Release files", section),
        ("  Downloading files", section),
        ("Available releases", section),
        ("Installed releases", section),
        ("Updating ri binary from v1 to v2", section),
        ("No need to update ri binary", section),
        ("Updating reference definitions", section),
        ("» Requested:", Some("96")),
        ("⚠ Checksum verification disabled", Some("93")),
        ("✓ Done", Some("92")),
        ("√ hugo (v1)", Some("92")),
        ("✗ Failed", Some("91")),
        ("Version: v1.0.0", None),
        ("  indented text", None),
    ];
    for (line, color) in cases {
        let output = Output::buffered(true, false);
        output.write(line).unwrap();
        let expected = match color {
            Some(color) => format!("\u{1b}[{color}m{line}\u{1b}[0m"),
            None => line.to_owned(),
        };
        assert_eq!(output.contents(), expected, "{line:?}");
    }
}

/// An installed ri parses this line from the next version and passes its environment on.
#[test]
fn version_line_stays_plain_when_color_is_forced() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    let output = fixture
        .command()
        .arg("version")
        .env("CLICOLOR_FORCE", "1")
        .assert()
        .success();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout).into_owned();
    let first = stdout.lines().next().unwrap();
    assert!(first.starts_with("Version: "), "{first:?}");
    assert!(!first.contains('\u{1b}'), "{first:?}");
}

#[test]
fn piped_output_is_printed_when_the_command_fails() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "gohugoio", "hugo", "http://127.0.0.1:9/hugo");

    let output = fixture
        .command()
        .args(["install", "hugo", "--version", "v1"])
        .assert()
        .failure();
    let stdout = String::from_utf8_lossy(&output.get_output().stdout).into_owned();
    assert!(stdout.contains("» Requested:"), "{stdout:?}");
}

#[tokio::test]
async fn download_progress_is_rendered_when_enabled() {
    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path("/asset");
            then.status(200).body("12345678");
        })
        .await;
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("asset");
    let output = Output::buffered(false, true);
    let progress = output.progress();

    ri::network::download_with_progress(
        &ri::network::client().unwrap(),
        &format!("{}/asset", server.base_url()),
        &destination,
        Some(&progress),
    )
    .await
    .unwrap();

    let rendered = output.contents();
    assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
    assert!(rendered.contains("8 B/8 B (100.0%)"), "{rendered:?}");
    assert!(rendered.ends_with('\n'), "{rendered:?}");
}

#[test]
fn cli_uses_colors_when_color_output_is_forced() {
    let fixture = CliFixture::new("http://127.0.0.1:9");
    fixture.write_reference("hugo", "gohugoio", "hugo", "https://example.test/hugo");

    fixture
        .command()
        .arg("list")
        .env("CLICOLOR_FORCE", "1")
        .env_remove("NO_COLOR")
        .assert()
        .success()
        .stdout("\u{1b}[1;94mAvailable releases\u{1b}[0m\n\u{1b}[96m» hugo\u{1b}[0m\n\n")
        .stderr("");
}

#[tokio::test]
async fn progress_write_failure_does_not_fail_the_download() {
    struct FailFinalWriter {
        buffer: Arc<Mutex<Vec<u8>>>,
    }

    impl std::io::Write for FailFinalWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let rendered = String::from_utf8_lossy(bytes);
            if rendered.contains("100.0%") && rendered.contains('\n') {
                return Err(std::io::Error::other("injected final output failure"));
            }
            self.buffer.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let server = httpmock::MockServer::start_async().await;
    server
        .mock_async(|when, then| {
            when.method(httpmock::Method::GET).path("/asset");
            then.status(200).body("12345678");
        })
        .await;
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("asset");
    std::fs::write(&destination, b"previous contents").unwrap();
    let output = Output::with_writer(
        FailFinalWriter {
            buffer: Arc::new(Mutex::new(Vec::new())),
        },
        false,
        true,
    );
    let progress = output.progress();

    let result = ri::network::download_with_progress(
        &ri::network::client().unwrap(),
        &format!("{}/asset", server.base_url()),
        &destination,
        Some(&progress),
    )
    .await;

    result.unwrap();
    assert_eq!(std::fs::read(destination).unwrap(), b"12345678".as_slice());
}

struct SignalWriter {
    buffer: Arc<Mutex<Vec<u8>>>,
    written: tokio::sync::mpsc::UnboundedSender<()>,
}

impl std::io::Write for SignalWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buffer.lock().unwrap().extend_from_slice(bytes);
        let _ = self.written.send(());
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn dropping_a_download_finishes_progress_without_replacing_the_destination() {
    use std::io::{Read, Write};
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (finish, finished) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 2048];
        let _ = stream.read(&mut request);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nx")
            .unwrap();
        stream.flush().unwrap();
        let _ = finished.recv();
    });
    let client =
        ri::network::client_with_timeouts(Duration::from_secs(30), Duration::from_secs(10))
            .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("download");
    std::fs::write(&destination, b"previous contents").unwrap();
    let (rendered_sender, mut rendered_receiver) = tokio::sync::mpsc::unbounded_channel();
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let output = Output::with_writer(
        SignalWriter {
            buffer: Arc::clone(&buffer),
            written: rendered_sender,
        },
        false,
        true,
    );
    let progress = output.progress();

    let url = format!("http://{address}/trickling");
    {
        let download =
            ri::network::download_with_progress(&client, &url, &destination, Some(&progress));
        tokio::pin!(download);
        tokio::select! {
            result = &mut download => panic!("download unexpectedly finished: {result:?}"),
            _ = rendered_receiver.recv() => {}
        }
    }
    finish.send(()).unwrap();
    server.join().unwrap();

    let rendered = String::from_utf8(buffer.lock().unwrap().clone()).unwrap();
    assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
    assert!(rendered.ends_with('\n'), "{rendered:?}");
    assert_eq!(
        std::fs::read(destination).unwrap(),
        b"previous contents".as_slice()
    );
}
