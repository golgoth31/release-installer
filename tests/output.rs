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
        "\u{1b}[1;34mInstalling \"hugo\"\u{1b}[0m\n\u{1b}[93m» Requested:\u{1b}[0m\n\u{1b}[92m✓ Done\u{1b}[0m\n"
    );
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
        .stdout("\u{1b}[1;34mAvailable releases\u{1b}[0m\n\u{1b}[93m» hugo\u{1b}[0m\n\n")
        .stderr("");
}

#[tokio::test]
async fn final_progress_failure_preserves_the_previous_destination() {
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

    assert!(result.is_err());
    assert_eq!(
        std::fs::read(destination).unwrap(),
        b"previous contents".as_slice()
    );
}

#[tokio::test]
async fn dropping_a_download_finishes_progress_without_replacing_the_destination() {
    use std::io::{Read, Write};
    use std::time::Duration;

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0_u8; 2048];
        let _ = stream.read(&mut request);
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nx")
            .unwrap();
        stream.flush().unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let _ = stream.write_all(b"456789012");
    });
    let client =
        ri::network::client_with_timeouts(Duration::from_secs(2), Duration::from_millis(100))
            .unwrap();
    let temp = tempfile::tempdir().unwrap();
    let destination = temp.path().join("download");
    std::fs::write(&destination, b"previous contents").unwrap();
    let output = Output::buffered(false, true);
    let progress = output.progress();

    let url = format!("http://{address}/trickling");
    {
        let download =
            ri::network::download_with_progress(&client, &url, &destination, Some(&progress));
        tokio::pin!(download);
        tokio::select! {
            result = &mut download => panic!("download unexpectedly finished: {result:?}"),
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
        }
    }
    server.join().unwrap();

    let rendered = output.contents();
    assert!(rendered.contains("\r\u{1b}[K["), "{rendered:?}");
    assert!(rendered.ends_with('\n'), "{rendered:?}");
    assert_eq!(
        std::fs::read(destination).unwrap(),
        b"previous contents".as_slice()
    );
}
