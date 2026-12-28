//! The one HTTP call this crate can make. No nu types here, so the plugin and
//! the `gemini-decide` executable share it. Errors are plain strings.
//!
//! API reference: <https://aistudio.google.com/docs/decisions-api>

use std::path::Path;
use std::time::Duration;

use serde_json::{Map, Value as Json, json};

use crate::picture::Picture;

/// The only endpoint used. Not configurable on purpose.
const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/decisions";

pub const DEFAULT_MODEL: &str = "gemini-decision-2";

pub const RESOLUTIONS: [&str; 4] = ["low", "medium", "high", "ultra_high"];

/// The API's own limit on a request with inline data.
const MAX_BODY_BYTES: usize = 100_000_000;

/// Per attempt.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Waits before the retries of a rate limit, server error or dropped
/// connection. Long runs over many images hit all three.
const BACKOFF: [Duration; 3] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(15),
];

/// Where the key is read from, relative to `$HOME`.
const KEY_FILE: &str = ".config/gemini/api_key";

/// Fallback when there is no key file.
pub const KEY_ENV: &str = "GEMINI_API_KEY";

/// `~/.config/gemini/api_key`, else the value of `$GEMINI_API_KEY`.
pub fn api_key(env_value: Option<String>) -> Result<String, String> {
    let from_file = std::env::var_os("HOME")
        .and_then(|home| std::fs::read_to_string(Path::new(&home).join(KEY_FILE)).ok());
    [from_file, env_value]
        .into_iter()
        .flatten()
        .map(|key| key.trim().to_string())
        .find(|key| !key.is_empty())
        .ok_or_else(|| {
            format!("no Gemini API key: put it in ~/{KEY_FILE} (preferred) or set ${KEY_ENV}")
        })
}

/// What the questions are asked about.
#[derive(Default)]
pub struct Input {
    /// Rules or background, sent first.
    pub context: Option<String>,
    /// Labelled example images, sent before the images to judge.
    pub examples: Vec<(String, Picture)>,
    /// The image or images to judge, all in one request.
    pub images: Vec<Picture>,
    pub resolution: Option<String>,
}

impl Input {
    /// The API's `input`. Questions are text-only, so examples have to go
    /// here, each one announced by a line of text.
    fn to_json(&self) -> Result<Json, String> {
        if self.images.is_empty() {
            return Err("no image to ask about".into());
        }
        if let Some(r) = &self.resolution
            && !RESOLUTIONS.contains(&r.as_str())
        {
            return Err(format!(
                "unknown resolution {r:?}: use {}",
                RESOLUTIONS.join(", ")
            ));
        }
        let text = |t: String| json!({ "type": "text", "text": t });
        let image = |p: &Picture| {
            let mut block = json!({ "type": "image", "data": p.base64(), "mime_type": p.mime });
            if let Some(r) = &self.resolution {
                block["resolution"] = json!(r);
            }
            block
        };

        let mut blocks = Vec::new();
        // The API joins adjacent text blocks with nothing between them.
        if let Some(context) = &self.context {
            blocks.push(text(format!("{}\n\n", context.trim())));
        }
        if !self.examples.is_empty() {
            blocks.push(text(
                "Labelled example images, for reference only:\n".into(),
            ));
            for (label, picture) in &self.examples {
                blocks.push(text(format!("Example of {label}:\n")));
                blocks.push(image(picture));
            }
            blocks.push(text(
                "End of examples. The questions are about what follows:\n".into(),
            ));
        }
        blocks.extend(self.images.iter().map(image));
        Ok(Json::Array(blocks))
    }
}

/// Send `questions` (the API's question map) about `input`; returns the whole
/// reply, `{answers, usage}`.
pub fn decide(key: &str, model: &str, input: &Input, questions: &Json) -> Result<Json, String> {
    let body = json!({ "model": model, "input": input.to_json()?, "questions": questions });
    let bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(format!(
            "request is {} MB, over the API's {} MB limit: send fewer or smaller images",
            bytes.len() / 1_000_000,
            MAX_BODY_BYTES / 1_000_000
        ));
    }
    post(ENDPOINT, key, &bytes, &BACKOFF)
}

fn post(url: &str, key: &str, body: &[u8], backoff: &[Duration]) -> Result<Json, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        // A 400 should come back as a response, so its message can be shown.
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        // The OS trust store, as in nu_plugin_jev: sandbox proxies present
        // their own CA, installed system-wide.
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();

    let mut waits = backoff.iter();
    loop {
        let (error, retry) = match attempt(&agent, url, key, body) {
            Ok((200..=299, text)) => {
                return serde_json::from_str(&text)
                    .map_err(|e| format!("Gemini's reply is not JSON: {e}"));
            }
            Ok((status, text)) => (
                format!("Gemini returned {status}: {}", error_message(&text)),
                status == 429 || status >= 500,
            ),
            Err(e) => (format!("request to Gemini failed: {e}"), true),
        };
        match waits.next() {
            Some(wait) if retry => std::thread::sleep(*wait),
            _ => return Err(error),
        }
    }
}

fn attempt(
    agent: &ureq::Agent,
    url: &str,
    key: &str,
    body: &[u8],
) -> Result<(u16, String), ureq::Error> {
    let mut response = agent
        .post(url)
        .header("x-goog-api-key", key)
        .header("Content-Type", "application/json")
        .send(body)?;
    let text = response.body_mut().read_to_string()?;
    Ok((response.status().as_u16(), text))
}

/// `error.message` (and `error.code`) from an error body, else the body.
fn error_message(text: &str) -> String {
    let json: Json = serde_json::from_str(text).unwrap_or_default();
    match (json["error"]["message"].as_str(), &json["error"]["code"]) {
        (Some(message), Json::String(code)) => format!("{message} ({code})"),
        (Some(message), _) => message.to_string(),
        _ => text.trim().to_string(),
    }
}

/// The answer to question `name`, without its `type` tag.
pub fn answer(reply: &Json, name: &str) -> Result<Map<String, Json>, String> {
    let mut answer = reply["answers"][name]
        .as_object()
        .cloned()
        .ok_or_else(|| format!("Gemini's reply has no answer for {name:?}"))?;
    answer.remove("type");
    Ok(answer)
}

// ── questions ───────────────────────────────────────────────────────────────

pub fn noul(question: &str, yes: Option<&str>, no: Option<&str>) -> Json {
    let mut q = json!({ "type": "noul", "instructions": question });
    if let Some(yes) = yes {
        q["criteria"]["true_description"] = json!(yes);
    }
    if let Some(no) = no {
        q["criteria"]["false_description"] = json!(no);
    }
    q
}

/// `options` is an object of name -> description, or a list of names that
/// need no description.
pub fn choice(question: &str, options: Json) -> Result<Json, String> {
    let criteria = match options {
        Json::Object(map) => map,
        Json::Array(names) => names
            .iter()
            .map(|n| {
                n.as_str()
                    .map(|n| (n.to_string(), json!("")))
                    .ok_or_else(|| "option names must be strings".to_string())
            })
            .collect::<Result<_, _>>()?,
        _ => return Err("options must be a record of name -> description, or a list".into()),
    };
    Ok(json!({ "type": "choice", "instructions": question, "criteria": criteria }))
}

pub fn score(question: &str, levels: Json) -> Json {
    json!({ "type": "score", "instructions": question, "criteria": levels })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn picture() -> Picture {
        Picture::from_bytes(b"\xff\xd8\xff\xe0rest".to_vec(), false).unwrap()
    }

    #[test]
    fn examples_come_labelled_and_before_the_image() {
        let input = Input {
            context: Some("Rules.".into()),
            examples: vec![("rat".into(), picture())],
            images: vec![picture()],
            resolution: Some("high".into()),
        };
        let blocks = input.to_json().unwrap();
        let kinds: Vec<_> = blocks
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["text"].as_str().unwrap_or("<image>").trim())
            .collect();
        assert_eq!(kinds[0], "Rules.");
        assert_eq!(kinds[2..4], ["Example of rat:", "<image>"]);
        assert_eq!(kinds.last(), Some(&"<image>"));
        assert_eq!(blocks[3]["mime_type"], "image/jpeg");
        assert_eq!(blocks[3]["resolution"], "high");
    }

    #[test]
    fn bad_input_is_refused_before_sending() {
        assert!(Input::default().to_json().is_err());
        let input = Input {
            images: vec![picture()],
            resolution: Some("huge".into()),
            ..Default::default()
        };
        assert!(input.to_json().unwrap_err().contains("ultra_high"));
    }

    #[test]
    fn question_shapes() {
        assert_eq!(noul("q", None, None).get("criteria"), None);
        assert_eq!(
            noul("q", Some("y"), None)["criteria"],
            json!({ "true_description": "y" })
        );
        assert_eq!(
            choice("q", json!(["a", "b"])).unwrap()["criteria"],
            json!({ "a": "", "b": "" })
        );
        assert!(choice("q", json!("a")).is_err());
    }

    /// Serve the given responses in turn; returns the URL and, on join, the
    /// requests seen.
    fn serve(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buf = [0; 4096];
                while !request.ends_with(b"BODY") {
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0, "connection closed before the body ended");
                    request.extend_from_slice(&buf[..n]);
                }
                seen.push(String::from_utf8(request).unwrap());
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (url, handle)
    }

    #[test]
    fn retries_a_busy_server() {
        let ok = r#"{"answers":{"q":{"type":"noul","noul":0.9,"confidence":0.9}}}"#;
        let (url, server) = serve(vec![(503, "busy"), (429, "slow down"), (200, ok)]);
        let reply = post(&url, "k", b"BODY", &[Duration::ZERO; 3]).unwrap();
        assert_eq!(answer(&reply, "q").unwrap()["noul"], 0.9);
        assert!(answer(&reply, "other").is_err());
        let seen = server.join().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[0].to_lowercase().contains("x-goog-api-key: k"));
    }

    #[test]
    fn a_bad_request_is_not_retried() {
        let (url, server) = serve(vec![(
            400,
            r#"{"error":{"code":"safety","message":"Blocked."}}"#,
        )]);
        let error = post(&url, "k", b"BODY", &[Duration::ZERO; 3]).unwrap_err();
        assert_eq!(error, "Gemini returned 400: Blocked. (safety)");
        assert_eq!(server.join().unwrap().len(), 1);
    }
}
