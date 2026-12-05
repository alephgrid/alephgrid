//! A command-line client for scripts and automation (backlog E2.5.1): read subcommands that
//! call a running server's MCP tools with an agent credential, printing text or `--json`.
//!
//! ```sh
//! alephgrid list --json
//! alephgrid schema WORKBOOK --json
//! alephgrid query WORKBOOK "SELECT count(*) FROM flights" --json
//! alephgrid result HANDLE --offset 100 --limit 100 --json
//! alephgrid tools --json
//! alephgrid call TOOL '{"workbook":"…"}' --json
//! ```
//!
//! The credential is an agent connection token (`agc_…`, from this machine), an OAuth access
//! token (`ago_…`), or a headless agent's key (`--client-id kc_… --key-file key.pem`, an
//! Ed25519 or P-256 key in PKCS#8 PEM), which is traded for a 1-hour token first.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use clap::Parser;
use serde_json::{json, Value};

#[derive(Parser, Debug)]
#[command(name = "alephgrid", about = "Read from a running Alephgrid server as an agent (for scripts).")]
struct ClientCli {
    #[command(subcommand)]
    command: Command,
    /// The server's address.
    #[arg(long, env = "ALEPHGRID_URL", default_value = "http://127.0.0.1:7878", global = true)]
    url: String,
    /// An agent connection token (agc_…) or OAuth access token (ago_…).
    #[arg(long, env = "ALEPHGRID_AGENT_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,
    /// A headless agent's client id (kc_…), with --key-file.
    #[arg(long, env = "ALEPHGRID_CLIENT_ID", global = true)]
    client_id: Option<String>,
    /// The headless agent's private key (PKCS#8 PEM, Ed25519 or P-256).
    #[arg(long, env = "ALEPHGRID_KEY_FILE", global = true)]
    key_file: Option<std::path::PathBuf>,
    /// Print the structured result as JSON.
    #[arg(long, global = true)]
    json: bool,
}

#[derive(clap::Subcommand, Debug)]
enum Command {
    /// Workbooks this credential may read.
    List,
    /// Tables, columns, sheets, saved queries and analyses of a workbook.
    Schema { workbook: String },
    /// Run a read-only SQL query.
    Query {
        workbook: String,
        sql: String,
        /// Seconds to wait before returning a job id.
        #[arg(long, default_value_t = 30)]
        wait: u64,
    },
    /// Rows of a result from its handle.
    Result {
        handle: String,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 100)]
        limit: u64,
    },
    /// The tools the server offers.
    Tools,
    /// Call any tool with JSON arguments.
    Call { tool: String, arguments: Option<String> },
}

/// The subcommands this module answers.
pub const SUBCOMMANDS: &[&str] = &["list", "schema", "query", "result", "tools", "call"];

fn b64(bytes: &[u8]) -> String {
    alephgrid_auth::webauthn::b64(bytes)
}

/// A headless agent's private key (PKCS#8 PEM): Ed25519 or P-256.
enum Key {
    Ed(ed25519_dalek::SigningKey),
    P256(p256::ecdsa::SigningKey),
}

impl Key {
    fn read(pem: &str) -> Result<Key> {
        let der = pem_der(pem)?;
        if let Ok(k) = <ed25519_dalek::SigningKey as ed25519_dalek::pkcs8::DecodePrivateKey>::from_pkcs8_der(&der) {
            return Ok(Key::Ed(k));
        }
        if let Ok(k) = <p256::ecdsa::SigningKey as p256::pkcs8::DecodePrivateKey>::from_pkcs8_der(&der) {
            return Ok(Key::P256(k));
        }
        bail!("the key file holds neither an Ed25519 nor a P-256 private key in PKCS#8 PEM")
    }

    fn alg(&self) -> &'static str {
        match self {
            Key::Ed(_) => "EdDSA",
            Key::P256(_) => "ES256",
        }
    }

    /// The public key as a JWK (for DPoP proofs).
    fn jwk(&self) -> Value {
        match self {
            Key::Ed(k) => json!({ "kty": "OKP", "crv": "Ed25519", "x": b64(k.verifying_key().as_bytes()) }),
            Key::P256(k) => {
                let point = k.verifying_key().to_encoded_point(false);
                json!({ "kty": "EC", "crv": "P-256", "x": b64(point.x().map(|x| x.as_slice()).unwrap_or_default()), "y": b64(point.y().map(|y| y.as_slice()).unwrap_or_default()) })
            }
        }
    }

    /// A compact JWS of `claims` with `header` (its `alg` is set here).
    fn sign(&self, mut header: Value, claims: &Value) -> String {
        header["alg"] = json!(self.alg());
        let input = format!("{}.{}", b64(header.to_string().as_bytes()), b64(claims.to_string().as_bytes()));
        let sig = match self {
            Key::Ed(k) => {
                use ed25519_dalek::Signer;
                k.sign(input.as_bytes()).to_bytes().to_vec()
            }
            Key::P256(k) => {
                use p256::ecdsa::signature::Signer;
                let s: p256::ecdsa::Signature = k.sign(input.as_bytes());
                s.to_bytes().to_vec()
            }
        };
        format!("{input}.{}", b64(&sig))
    }

    /// A client assertion for `client_id` at `audience` (private_key_jwt).
    fn assertion(&self, client_id: &str, audience: &str) -> String {
        let now = crate::auth::now_ms() / 1000;
        self.sign(json!({ "typ": "JWT" }), &json!({ "iss": client_id, "sub": client_id, "aud": audience, "iat": now, "exp": now + 120, "jti": crate::auth::random_id() }))
    }

    /// A DPoP proof (RFC 9449) for one request, naming `token` when one is sent.
    fn proof(&self, method: &str, url: &str, token: Option<&str>) -> String {
        let mut claims = json!({ "htm": method, "htu": url, "iat": crate::auth::now_ms() / 1000, "jti": crate::auth::random_id() });
        if let Some(t) = token {
            claims["ath"] = json!(crate::auth::dpop::ath(t));
        }
        self.sign(json!({ "typ": "dpop+jwt", "jwk": self.jwk() }), &claims)
    }
}

fn pem_der(pem: &str) -> Result<zeroize::Zeroizing<Vec<u8>>> {
    use base64::Engine;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect::<Vec<_>>().join("");
    Ok(zeroize::Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(body.trim()).context("the key file is not PEM")?))
}

/// How calls authenticate: a bearer token, or a DPoP-bound token and the key that proves it.
struct Credential {
    token: String,
    key: Option<Key>,
}

async fn credential(cli: &ClientCli, http: &reqwest::Client, base: &str) -> Result<Credential> {
    if let Some(t) = &cli.token {
        return Ok(Credential { token: t.clone(), key: None });
    }
    let (Some(client), Some(key)) = (&cli.client_id, &cli.key_file) else {
        bail!("give a credential: --token (ALEPHGRID_AGENT_TOKEN), or --client-id with --key-file for a headless agent");
    };
    let pem = zeroize::Zeroizing::new(std::fs::read_to_string(key).with_context(|| format!("reading {}", key.display()))?);
    let key = Key::read(&pem)?;
    let a = key.assertion(client, base);
    let token_url = format!("{base}/oauth/token");
    // A headless agent always binds its token to its key (DPoP), so a copied token is useless.
    let res = http
        .post(&token_url)
        .header("dpop", key.proof("POST", &token_url, None))
        .form(&[
            ("grant_type", "client_credentials"),
            ("client_assertion_type", crate::auth::keyclient::ASSERTION_TYPE),
            ("client_assertion", a.as_str()),
            ("resource", format!("{base}/mcp").as_str()),
        ])
        .send()
        .await?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        bail!("the server refused the key: {}", body["error_description"].as_str().or(body["error"].as_str()).unwrap_or("no reason given"));
    }
    let token = body["access_token"].as_str().map(str::to_string).ok_or_else(|| anyhow!("the server returned no access token"))?;
    let bound = body["token_type"].as_str().is_some_and(|t| t.eq_ignore_ascii_case("dpop"));
    Ok(Credential { token, key: bound.then_some(key) })
}

async fn rpc(http: &reqwest::Client, base: &str, cred: &Credential, method: &str, params: Value) -> Result<Value> {
    let url = format!("{base}/mcp");
    let mut req = http.post(&url).header("mcp-protocol-version", crate::mcp::PROTOCOL_VERSIONS[0]);
    req = match &cred.key {
        Some(key) => req.header("authorization", format!("DPoP {}", cred.token)).header("dpop", key.proof("POST", &url, Some(&cred.token))),
        None => req.bearer_auth(&cred.token),
    };
    let res = req.json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })).send().await.with_context(|| format!("no answer from {base}"))?;
    let status = res.status();
    let body: Value = res.json().await.unwrap_or(Value::Null);
    if status == reqwest::StatusCode::UNAUTHORIZED {
        bail!("the server did not accept the credential (agc_ tokens work only from the server's own machine; use OAuth or a headless agent elsewhere)");
    }
    if let Some(e) = body.get("error") {
        bail!("{}", e["message"].as_str().unwrap_or("the server returned an error"));
    }
    Ok(body["result"].clone())
}

/// Run a client subcommand (`args` without the program name).
pub async fn run(args: Vec<String>) -> Result<()> {
    let cli = ClientCli::parse_from(std::iter::once("alephgrid".to_string()).chain(args));
    let base = cli.url.trim_end_matches('/').to_string();
    let http = reqwest::Client::builder().timeout(Duration::from_secs(300)).build()?;
    let cred = credential(&cli, &http, &base).await?;
    let (method, params) = match &cli.command {
        Command::Tools => ("tools/list", json!({})),
        Command::List => ("tools/call", json!({ "name": "list_workbooks", "arguments": {} })),
        Command::Schema { workbook } => ("tools/call", json!({ "name": "describe_workbook", "arguments": { "workbook": workbook } })),
        Command::Query { workbook, sql, wait } => ("tools/call", json!({ "name": "run_query", "arguments": { "workbook": workbook, "sql": sql, "wait_seconds": wait } })),
        Command::Result { handle, offset, limit } => ("tools/call", json!({ "name": "fetch_result", "arguments": { "handle": handle, "offset": offset, "limit": limit } })),
        Command::Call { tool, arguments } => {
            let args: Value = match arguments {
                Some(a) => serde_json::from_str(a).context("the arguments must be a JSON object")?,
                None => json!({}),
            };
            ("tools/call", json!({ "name": tool, "arguments": args }))
        }
    };
    let result = rpc(&http, &base, &cred, method, params).await?;
    if method == "tools/list" {
        if cli.json {
            println!("{}", serde_json::to_string_pretty(&result["tools"])?);
        } else {
            for t in result["tools"].as_array().into_iter().flatten() {
                println!("{:28} {}", t["name"].as_str().unwrap_or(""), t["title"].as_str().or(t["description"].as_str()).unwrap_or(""));
            }
        }
        return Ok(());
    }
    let failed = result["isError"].as_bool().unwrap_or(false);
    if cli.json {
        let out = if result["structuredContent"].is_null() { result.clone() } else { result["structuredContent"].clone() };
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        for c in result["content"].as_array().into_iter().flatten() {
            if let Some(t) = c["text"].as_str() {
                println!("{t}");
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
    Ok(())
}
