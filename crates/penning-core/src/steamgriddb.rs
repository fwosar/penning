use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use tempfile::NamedTempFile;
use ureq::Agent;
use ureq::http::Uri;

use crate::art::Picture;
use crate::paths::Paths;
use crate::{Context, Error, Result};

const API: &str = "https://www.steamgriddb.com/api/v2";
/// The server sends the URLs of the pictures, so they're checked.
const PICTURE_HOST: &str = "steamgriddb.com";
pub const KEY_PAGE: &str = "https://www.steamgriddb.com/profile/preferences";
/// The largest banners are about half this size.
const MAX_PICTURE_BYTES: u64 = 48 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Game {
    pub id: u64,
    pub name: String,
    /// Unix time in seconds.
    pub release_date: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Found {
    pub url: String,
    pub thumb: String,
}

#[derive(Deserialize)]
struct Answer<T> {
    data: Option<T>,
    #[serde(default)]
    errors: Vec<String>,
}

#[derive(Clone)]
pub struct Client {
    api: String,
    key: String,
    agent: Agent,
}

/// Next to the chambers and not inside one, so no program can read it.
fn key_file(paths: &Paths) -> PathBuf {
    paths.data().join("steamgriddb.key")
}

pub fn has_key(paths: &Paths) -> bool {
    fs::read_to_string(key_file(paths)).is_ok_and(|key| !key.trim().is_empty())
}

/// Only the user can read the file.
pub fn set_key(paths: &Paths, key: &str) -> Result<()> {
    let file = key_file(paths);
    let write = || {
        fs::create_dir_all(paths.data())?;
        // Temporary files are private from the start.
        let mut new = NamedTempFile::new_in(paths.data())?;
        new.write_all(key.trim().as_bytes())?;
        new.persist(&file)?;
        Ok(())
    };
    write().context(|| format!("writing {}", file.display()))
}

impl Client {
    /// Returns `None` if no API key is set.
    pub fn new(paths: &Paths) -> Result<Option<Self>> {
        let file = key_file(paths);
        let key = match fs::read_to_string(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            key => key.context(|| format!("reading {}", file.display()))?,
        };
        let key = key.trim().to_string();
        // Lets tests replace the server. Never in a release build.
        #[cfg(debug_assertions)]
        if let Ok(api) = std::env::var("PENNING_TEST_STEAMGRIDDB") {
            return Ok((!key.is_empty()).then(|| Self::at(&api, key)));
        }
        Ok((!key.is_empty()).then(|| Self::at(API, key)))
    }

    fn at(api: &str, key: String) -> Self {
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .build()
            .into();
        Self {
            api: api.into(),
            key,
            agent,
        }
    }

    /// Best match first.
    pub fn search(&self, name: &str) -> Result<Vec<Game>> {
        self.get(&format!("/search/autocomplete/{}", encode(name)))
    }

    pub fn pictures(&self, game: u64, picture: Picture) -> Result<Vec<Found>> {
        self.get(&match picture {
            // The other formats are landscape or square.
            Picture::Cover => format!("/grids/game/{game}?dimensions=600x900,342x482,660x930"),
            Picture::Banner => format!("/heroes/game/{game}"),
            Picture::Logo => format!("/logos/game/{game}"),
        })
    }

    /// Kinds without a picture, and ones that can't be downloaded, are left
    /// out.
    pub fn first_pictures(&self, name: &str) -> Result<Vec<(Picture, NamedTempFile)>> {
        let Some(game) = self.search(name)?.into_iter().next() else {
            return Ok(Vec::new());
        };
        let first = |picture| {
            let found = self.pictures(game.id, picture).ok()?;
            let file = self.fetch(found.first()?).ok()?;
            Some((picture, file))
        };
        Ok(thread::scope(|scope| {
            let kinds = [Picture::Cover, Picture::Banner, Picture::Logo];
            kinds
                .map(|picture| scope.spawn(move || first(picture)))
                .into_iter()
                .filter_map(|thread| thread.join().ok().flatten())
                .collect()
        }))
    }

    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let mut response = self
            .agent
            .get(format!("{}{path}", self.api))
            .header("Authorization", format!("Bearer {}", self.key))
            .call()
            .map_err(failed)?;
        let status = response.status();
        if status == 401 {
            return Err(Error::Key);
        }
        let answer: Answer<T> = response
            .body_mut()
            .read_json()
            .map_err(|_| Error::SteamGridDb(format!("unexpected answer ({status})")))?;
        answer.data.ok_or_else(|| {
            Error::SteamGridDb(match answer.errors.as_slice() {
                [] => format!("unexpected answer ({status})"),
                errors => errors.join(", "),
            })
        })
    }

    /// The API key isn't sent, because this is a different server.
    pub fn download(&self, url: &str) -> Result<Vec<u8>> {
        if !is_trusted(url) && !url.starts_with(&self.api) {
            return Err(Error::SteamGridDb(format!("unexpected address {url}")));
        }
        let mut response = self.agent.get(url).call().map_err(failed)?;
        if !response.status().is_success() {
            let status = response.status();
            return Err(Error::SteamGridDb(format!("no picture ({status})")));
        }
        let body = response.body_mut().with_config().limit(MAX_PICTURE_BYTES);
        body.read_to_vec().map_err(failed)
    }

    /// The file is deleted when dropped.
    pub fn fetch(&self, found: &Found) -> Result<NamedTempFile> {
        let bytes = self.download(&found.url)?;
        let path = found.url.split(['?', '#']).next().unwrap_or_default();
        let extension = path.rsplit_once('.').map_or("", |(_, extension)| extension);
        let write = || {
            let mut file = tempfile::Builder::new()
                .suffix(&format!(".{extension}"))
                .tempfile()?;
            file.write_all(&bytes)?;
            file.flush()?;
            Ok(file)
        };
        write().context(|| "saving a picture".into())
    }
}

fn failed(error: ureq::Error) -> Error {
    Error::SteamGridDb(error.to_string())
}

fn is_trusted(url: &str) -> bool {
    let Ok(uri) = url.parse::<Uri>() else {
        return false;
    };
    let host = uri.host().unwrap_or_default();
    uri.scheme_str() == Some("https")
        && (host == PICTURE_HOST
            || host
                .strip_suffix(PICTURE_HOST)
                .is_some_and(|h| h.ends_with('.')))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::os::unix::fs::PermissionsExt;

    /// Answers one request and returns it.
    fn ask<T>(
        status: &str,
        body: &str,
        ask: impl FnOnce(Client) -> Result<T>,
    ) -> (Result<T>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let answer = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            stream.write_all(answer.as_bytes()).unwrap();
            String::from_utf8(request).unwrap()
        });
        let result = ask(Client::at(&api, "secret".into()));
        (result, server.join().unwrap())
    }

    #[test]
    fn games_are_found() {
        let body = r#"{"success":true,"data":[{"id":7,"name":"Hades","types":["steam"],"verified":true},{"id":8,"name":"Hades II","release_date":1}]}"#;
        let (games, request) = ask("200 OK", body, |client| client.search("a/b ä?"));
        let games = games.unwrap();
        assert_eq!(games[0].name, "Hades");
        assert_eq!(games[0].release_date, None);
        assert_eq!(games[1].release_date, Some(1));
        assert!(request.starts_with("GET /search/autocomplete/a%2Fb%20%C3%A4%3F "));
        assert!(
            request
                .to_lowercase()
                .contains("authorization: bearer secret")
        );
    }

    #[test]
    fn the_first_pictures_are_taken_and_missing_ones_left_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let server = {
            let api = api.clone();
            // One search, three lists and two pictures.
            thread::spawn(move || {
                for _ in 0..6 {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = Vec::new();
                    while !request.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).unwrap();
                        request.push(byte[0]);
                    }
                    let request = String::from_utf8(request).unwrap();
                    let path = request.split(' ').nth(1).unwrap();
                    let list = |kind: &str| {
                        let found = |n| format!(r#"{{"url":"{api}/{kind}{n}.png","thumb":""}}"#);
                        format!(r#"{{"data":[{},{}]}}"#, found(1), found(2))
                    };
                    let body = match path.split(['/', '?']).nth(1).unwrap() {
                        "search" => r#"{"data":[{"id":7,"name":"A"},{"id":8,"name":"B"}]}"#.into(),
                        "grids" if path.contains("/game/7?") => list("cover"),
                        "heroes" if path.ends_with("/game/7") => list("banner"),
                        "logos" => r#"{"data":[]}"#.into(),
                        file => file.to_string(),
                    };
                    let length = body.len();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                    );
                    stream.write_all((head + &body).as_bytes()).unwrap();
                }
            })
        };
        let pictures = Client::at(&api, "secret".into())
            .first_pictures("A")
            .unwrap();
        server.join().unwrap();
        let read: Vec<_> = pictures
            .iter()
            .map(|(picture, file)| (*picture, fs::read_to_string(file.path()).unwrap()))
            .collect();
        let expected = [
            (Picture::Cover, "cover1.png".to_string()),
            (Picture::Banner, "banner1.png".to_string()),
        ];
        assert_eq!(read, expected);
    }

    #[test]
    fn errors_are_told_apart() {
        let wrong = r#"{"success":false,"errors":["Invalid key format"]}"#;
        let (result, _) = ask("401 Unauthorized", wrong, |client| client.search("x"));
        assert!(matches!(result, Err(Error::Key)));
        let gone = r#"{"success":false,"errors":["Game not found"]}"#;
        let (result, _) = ask("404 Not Found", gone, |c| c.pictures(1, Picture::Logo));
        assert!(result.unwrap_err().to_string().contains("Game not found"));
        let (result, _) = ask("502 Bad Gateway", "<html>", |client| client.search("x"));
        assert!(result.unwrap_err().to_string().contains("502"));
    }

    #[test]
    fn pictures_only_come_from_steamgriddb() {
        assert!(is_trusted("https://cdn2.steamgriddb.com/grid/a.png"));
        for url in [
            "http://cdn2.steamgriddb.com/a.png",
            "https://notsteamgriddb.com/a.png",
            "https://steamgriddb.com.example.org/a.png",
            "https://steamgriddb.com@example.org/a.png",
            "file:///etc/passwd",
            "",
        ] {
            assert!(!is_trusted(url), "{url} was accepted");
        }
    }

    #[test]
    fn the_key_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path().join("data"));
        assert!(Client::new(&paths).unwrap().is_none());
        set_key(&paths, " secret\n").unwrap();
        assert_eq!(Client::new(&paths).unwrap().unwrap().key, "secret");
        let mode = fs::metadata(key_file(&paths)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        set_key(&paths, "").unwrap();
        assert!(Client::new(&paths).unwrap().is_none());
    }
}
