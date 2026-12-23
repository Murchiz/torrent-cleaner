use super::*;
use crate::torrent::TorrentFile;
use serde_json::json;
use sha1::{Digest, Sha1};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::thread;

fn password_login(port: u16) -> Login {
    Login {
        port,
        auth: Credentials::Password {
            user: "test".into(),
            password: "a&b".into(),
        },
    }
}

// Serve real HTTP with one connection per request. Check method, target,
// authentication and form bodies, including that no unsolicited start occurs.
struct Mock {
    listener: TcpListener,
    port: u16,
    replies: Vec<(String, String)>,
    bearer: bool,
}

impl Mock {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        Self {
            listener,
            port,
            replies: Vec::new(),
            bearer: false,
        }
    }

    fn reply(&mut self, request: &str, response: &str) {
        self.replies
            .push((request.to_string(), response.to_string()));
    }

    fn login(&mut self) {
        if !self.bearer {
            self.reply("POST auth/login username=test&password=a%26b", "");
        }
        self.reply("GET app/version", "v5.3.1");
        self.reply("GET app/webapiVersion", "2.16.0");
    }

    fn serve(self) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            for (expected, response) in self.replies {
                let (mut socket, _) = self.listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut request = request
                    .split(" HTTP/")
                    .next()
                    .unwrap()
                    .replace("/api/v2/", "");
                let mut len = 0;
                let mut cookie_auth = false;
                let mut key_auth = false;
                for line in reader.by_ref().lines() {
                    let line = line.unwrap();
                    if line.is_empty() {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    let value = value.trim();
                    match name.to_lowercase().as_str() {
                        "content-length" => len = value.parse().unwrap(),
                        "cookie" => {
                            assert_eq!(value, format!("QBT_SID_{}=test-session", self.port));
                            cookie_auth = true;
                        }
                        "authorization" => {
                            assert_eq!(value, "Bearer mock-Key");
                            key_auth = true;
                        }
                        _ => {}
                    }
                }
                if len != 0 {
                    let mut body = vec![0; len];
                    reader.read_exact(&mut body).unwrap();
                    request.push(' ');
                    request.push_str(&String::from_utf8(body).unwrap());
                }
                assert_eq!(request, expected);
                let cookie = if request.starts_with("POST auth/login ") {
                    assert!(!self.bearer && !cookie_auth && !key_auth);
                    format!(
                        "Set-Cookie: QBT_SID_{}=test-session; HttpOnly; Path=/\r\n",
                        self.port
                    )
                } else {
                    assert_eq!((cookie_auth, key_auth), (!self.bearer, self.bearer));
                    String::new()
                };
                if response.is_empty() {
                    write!(
                        socket,
                        "HTTP/1.1 204 No Content\r\n{cookie}Connection: close\r\n\r\n"
                    )
                    .unwrap();
                } else {
                    write!(socket, "HTTP/1.1 200 OK\r\n{cookie}Content-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                }
            }
        })
    }
}

const INFO: &str = "d4:name3:old6:lengthi3e12:piece lengthi1e6:pieces60:123456789012345678901234567890123456789012345678901234567890e";

#[test]
fn browse_import_check_then_explicit_start() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hash = format!("{:x}", Sha1::digest(INFO.as_bytes()));
    let data = format!("d4:info{INFO}7:comment3:fooe");
    let entry = |state: &str, progress: f64| {
        json!([{
            "hash":hash, "infohash_v1":hash, "name":"Renamed", "state":state, "progress":progress,
            "save_path":root, "content_path":root.join("new")
        }])
        .to_string()
    };
    let stopped = entry("stoppedDL", 0.5);
    let info = format!("GET torrents/info?hashes={hash}");
    let files = format!("GET torrents/files?hash={hash}");
    let pieces = format!("GET torrents/pieceStates?hash={hash}");
    let names = r#"[{"index":0,"name":"new","size":3}]"#;
    let mut mock = Mock::new();
    mock.login();
    mock.reply("GET torrents/info", &stopped);
    mock.reply("GET torrents/info", "[]");
    mock.reply(&info, &stopped);
    mock.reply(&format!("GET torrents/export?hash={hash}"), &data);
    mock.reply(&files, names);
    for states in ["[2,0,1]", "[2,3,1]", "[2]"] {
        mock.reply(&info, &stopped);
        mock.reply(&files, names);
        mock.reply(&pieces, states);
    }
    for status in [&entry("downloading", 0.5), &stopped, &stopped] {
        mock.reply(&info, status);
        mock.reply(&files, names);
    }
    mock.reply(&format!("POST torrents/recheck hashes={hash}"), "");
    mock.reply(&info, &entry("checkingDL", 0.6));
    mock.reply(&info, &stopped);
    mock.reply(&info, &stopped);
    mock.reply(&files, names);
    mock.reply(&pieces, "[2,0,2]");
    mock.reply(&info, &stopped);
    mock.reply(&files, names);
    mock.reply(&format!("POST torrents/start hashes={hash}"), "");
    let complete = entry("uploading", 1.);
    mock.reply(&info, &complete);
    mock.reply(&info, &complete);
    mock.reply(&files, names);
    mock.reply(&pieces, "[2,2,2]");
    mock.reply("POST auth/logout", "");
    let port = mock.port;
    let server = mock.serve();
    let client = Client::connect(&password_login(port)).unwrap();
    let library = client.library().unwrap();
    let local = parse_torrent(data.as_bytes()).unwrap();
    assert!(client.allow_cleanup(&local, root, true).is_err());
    assert!(client.import("all").is_err());
    assert!(client.import(&format!("{hash}|{hash}")).is_err());
    let import = client.import(&library[0].hash).unwrap();
    assert_eq!(import.folder, root);
    assert!(!import.dedicated);
    let torrent = &import.torrent;
    assert_eq!(torrent.info_hash, hash);
    assert_eq!(torrent.info.files[0].full_path(), Path::new("new"));
    use PieceState::{Downloading, Unavailable, Valid};
    assert_eq!(
        client.pieces(torrent, root).unwrap(),
        [Valid, Unavailable, Downloading]
    );
    assert!(client.pieces(torrent, root).is_err());
    assert!(client.pieces(torrent, root).is_err());
    let cancel = AtomicBool::new(false);
    assert!(client.recheck(torrent, root, &cancel, |_, _| {}).is_err());
    assert!(
        client
            .recheck(torrent, &root.join("wrong"), &cancel, |_, _| {})
            .is_err()
    );
    let result = client.recheck(torrent, root, &cancel, |_, _| {}).unwrap();
    assert_eq!(result, [Valid, Unavailable, Valid]);
    let result = client.repair(torrent, root, &cancel, |_, _| {}).unwrap();
    assert_eq!(result, [Valid, Valid, Valid]);
    client.logout();
    server.join().unwrap();
}

#[test]
fn failed_login_does_not_open_a_session() {
    let mut mock = Mock::new();
    mock.reply("POST auth/login username=test&password=a%26b", "Fails.");
    let port = mock.port;
    let server = mock.serve();
    assert!(Client::connect(&password_login(port)).is_err());
    server.join().unwrap();
}

#[test]
fn api_key_is_sent_on_get_and_post_without_auth_endpoints() {
    let mut mock = Mock::new();
    mock.bearer = true;
    mock.login();
    mock.reply("POST torrents/recheck hashes=test", "");
    mock.reply("GET torrents/info", "[]");
    let login = Login {
        port: mock.port,
        auth: Credentials::ApiKey {
            api_key: " mock-Key ".into(),
        },
    };
    let server = mock.serve();
    let client = Client::connect(&login).unwrap();
    client
        .post("torrents/recheck", &[("hashes", "test")])
        .unwrap();
    client.logout(); // No request or key revocation.
    assert!(client.library().unwrap().is_empty());
    server.join().unwrap();
}

#[test]
fn stored_credentials_support_both_methods_and_legacy_passwords() {
    let old = r#"{"port":8080,"user":"test","password":"a&b"}"#;
    let login: Login = serde_json::from_str(old).unwrap();
    assert!(
        matches!(login.auth, Credentials::Password { user, password } if user == "test" && password == "a&b")
    );
    let key = Login {
        port: 9090,
        auth: Credentials::ApiKey {
            api_key: "mock-Key".into(),
        },
    };
    let restored: Login = serde_json::from_slice(&serde_json::to_vec(&key).unwrap()).unwrap();
    assert_eq!(restored.port, 9090);
    assert!(matches!(restored.auth, Credentials::ApiKey { api_key } if api_key == "mock-Key"));
}

#[test]
fn legacy_login_accepts_ok_body() {
    let mut mock = Mock::new();
    mock.login();
    mock.replies[0].1 = "Ok.".into();
    let port = mock.port;
    let server = mock.serve();
    Client::connect(&password_login(port)).unwrap();
    server.join().unwrap();
}

#[test]
fn cleanup_fails_closed_for_active_and_overlapping_torrents() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("show");
    std::fs::create_dir(&root).unwrap();
    let mut torrent = parse_torrent(format!("d4:info{INFO}e").as_bytes()).unwrap();
    torrent.info.files.push(TorrentFile {
        path: vec!["b".into()],
        length: 0,
    });
    let hash = &torrent.info_hash;
    let entry = |hash: &str, state: &str| {
        json!([{
            "hash":hash, "name":"show", "state":state, "progress":0.5,
            "save_path":dir.path(), "content_path":root, "root_path":root
        }])
        .to_string()
    };
    let mut mock = Mock::new();
    mock.login();
    mock.reply("GET torrents/info", &entry(&"a".repeat(40), "downloading"));
    for state in ["downloading", "stoppedDL"] {
        mock.reply("GET torrents/info", &entry(hash, state));
        mock.reply(
            &format!("GET torrents/info?hashes={hash}"),
            &entry(hash, state),
        );
        mock.reply(
            &format!("GET torrents/files?hash={hash}"),
            r#"[{"index":0,"name":"show/old","size":3},{"index":1,"name":"show/b","size":0}]"#,
        );
    }
    let port = mock.port;
    let server = mock.serve();
    let client = Client::connect(&password_login(port)).unwrap();
    assert!(client.allow_cleanup(&torrent, &root, false).is_err());
    assert!(client.allow_cleanup(&torrent, &root, true).is_err());
    client.allow_cleanup(&torrent, &root, true).unwrap();
    server.join().unwrap();
}

#[test]
fn dedicated_root_must_match_every_file_and_size() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("collection");
    std::fs::create_dir(&folder).unwrap();
    let entry = serde_json::from_value(json!({
        "hash":"a".repeat(40), "name":"collection", "state":"stoppedUP", "progress":1.,
        "save_path":dir.path(), "root_path":folder, "content_path":folder
    }))
    .unwrap();
    let mut torrent = parse_torrent(format!("d4:info{INFO}e").as_bytes()).unwrap();
    torrent.info.files.push(TorrentFile {
        path: vec!["b".into()],
        length: 0,
    });
    let resolve = |name: &str, size: u64| {
        let files = serde_json::from_value(json!([
            {"index":1,"name":"collection/b","size":0},
            {"index":0,"name":name,"size":size}
        ]))
        .unwrap();
        Layout::resolve(&entry, &torrent, files)
    };
    let layout = resolve("collection/sub/a", 3).unwrap();
    assert!(layout.dedicated);
    assert_eq!(layout.folder, folder);
    assert_eq!(layout.paths[0], ["sub", "a"]);
    assert!(resolve("collection/sub/a", 4).is_err());
    for name in [
        "collection/../a",
        "C:\\other\\a",
        "sibling/a",
        "/absolute",
        "collection/b",
    ] {
        assert!(resolve(name, 3).is_err());
    }
}
