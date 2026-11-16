use std::collections::HashSet;
use std::time::Duration;

/// A configured REST source: a set of declared GET operations.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestApi {
    /// How the token is sent; Opsgenie wants `GenieKey`.
    #[serde(default)]
    pub auth: AuthScheme,
    pub tools: Vec<RestTool>,
}

/// The `Authorization` scheme a REST source expects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthScheme {
    #[default]
    Bearer,
    GenieKey,
}

/// One declared GET operation.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub path: String,
    #[serde(default)]
    pub params: Vec<RestParam>,
}

/// One query parameter of a declared GET operation.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct RestParam {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
}

/// A declared tool and the query pairs of one call to it.
pub type Resolved<'a> = (&'a RestTool, Vec<(String, String)>);

/// A hostile server must not fill memory.
const MAX_BODY: usize = 8 * 1024 * 1024;

impl RestApi {
    /// Validate the declaration; the message names the first problem.
    pub fn check(&self) -> Result<(), String> {
        if self.tools.is_empty() || self.tools.len() > 64 {
            return Err("tools must have 1..=64 entries".into());
        }

        let mut seen = HashSet::new();
        for tool in &self.tools {
            if tool.name.is_empty() || tool.name.len() > 64 {
                return Err(format!(
                    "tool {}: name must be 1..=64 characters",
                    tool.name
                ));
            }
            if !tool
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            {
                return Err(format!("tool {}: name must match [a-z0-9_]+", tool.name));
            }
            if !seen.insert(tool.name.clone()) {
                return Err(format!("tool {}: duplicate tool name", tool.name));
            }
            if tool.description.chars().count() > 2048 {
                return Err(format!(
                    "tool {}: description must be at most 2048 characters",
                    tool.name
                ));
            }

            if !tool.path.starts_with('/') {
                return Err(format!("tool {}: path must start with /", tool.name));
            }
            if tool.path.chars().count() > 256 {
                return Err(format!(
                    "tool {}: path must be at most 256 characters",
                    tool.name
                ));
            }
            if tool.path.contains("..") || tool.path.contains("//") {
                return Err(format!(
                    "tool {}: path must not contain .. or //",
                    tool.name
                ));
            }
            if tool.path.chars().any(|c| {
                c == '?'
                    || c == '#'
                    || c == '\\'
                    || c == '@'
                    || c == '%'
                    || c.is_whitespace()
                    || c.is_control()
            }) {
                return Err(format!(
                    "tool {}: path contains a forbidden character",
                    tool.name
                ));
            }

            if tool.params.len() > 32 {
                return Err(format!("tool {}: at most 32 params", tool.name));
            }

            let mut seen_params = HashSet::new();
            for param in &tool.params {
                if param.name.is_empty() || param.name.len() > 64 {
                    return Err(format!(
                        "tool {}: param {}: name must be 1..=64 characters",
                        tool.name, param.name
                    ));
                }
                if !param.name.chars().all(|c| {
                    c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '[' || c == ']'
                }) {
                    return Err(format!(
                        "tool {}: param {}: name must match [A-Za-z0-9_.\\[\\]]+",
                        tool.name, param.name
                    ));
                }
                if param.description.chars().count() > 1024 {
                    return Err(format!(
                        "tool {}: param {}: description must be at most 1024 characters",
                        tool.name, param.name
                    ));
                }
                if !seen_params.insert(param.name.clone()) {
                    return Err(format!(
                        "tool {}: param {}: duplicate param name",
                        tool.name, param.name
                    ));
                }
            }
        }

        Ok(())
    }

    /// The MCP tool shapes for the declared operations.
    pub fn tools(&self) -> Vec<crate::mcp::McpTool> {
        self.tools
            .iter()
            .map(|tool| {
                let mut properties = serde_json::Map::new();
                for param in &tool.params {
                    properties.insert(
                        param.name.clone(),
                        serde_json::json!({
                            "type": "string",
                            "description": param.description.clone(),
                        }),
                    );
                }

                let required: Vec<&str> = tool
                    .params
                    .iter()
                    .filter(|param| param.required)
                    .map(|param| param.name.as_str())
                    .collect();

                let input_schema = serde_json::json!({
                    "type": "object",
                    "properties": properties,
                    "required": required,
                    "additionalProperties": false,
                });

                crate::mcp::McpTool {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    read_only_hint: Some(true),
                    destructive_hint: Some(false),
                    input_schema,
                }
            })
            .collect()
    }

    /// Resolve a tool call into the declared tool and its query pairs.
    pub fn query_pairs(
        &self,
        name: &str,
        args: &serde_json::Map<String, serde_json::Value>,
    ) -> Result<Resolved<'_>, String> {
        let tool = self
            .tools
            .iter()
            .find(|tool| tool.name == name)
            .ok_or_else(|| format!("unknown tool {name}"))?;

        let declared: HashSet<&str> = tool
            .params
            .iter()
            .map(|param| param.name.as_str())
            .collect();
        for arg in args.keys() {
            if !declared.contains(arg.as_str()) {
                return Err(format!("tool {name}: unknown argument {arg}"));
            }
        }

        let mut pairs = Vec::new();
        for param in &tool.params {
            let value = match args.get(&param.name) {
                Some(value) => value,
                None => {
                    if param.required {
                        return Err(format!(
                            "tool {name}: missing required argument {}",
                            param.name
                        ));
                    }
                    continue;
                }
            };

            match value {
                serde_json::Value::Null => {
                    if param.required {
                        return Err(format!(
                            "tool {name}: missing required argument {}",
                            param.name
                        ));
                    }
                }
                serde_json::Value::String(text) => {
                    pairs.push((param.name.clone(), text.clone()));
                }
                serde_json::Value::Number(number) => {
                    pairs.push((param.name.clone(), number.to_string()));
                }
                serde_json::Value::Bool(boolean) => {
                    pairs.push((param.name.clone(), boolean.to_string()));
                }
                _ => {
                    return Err(format!(
                        "tool {name}: argument {} must be a string, number, bool, or null",
                        param.name
                    ));
                }
            }
        }

        Ok((tool, pairs))
    }

    /// Call one declared GET operation and return the MCP `CallToolResult` shape.
    pub async fn call(
        &self,
        client: &reqwest::Client,
        base: &str,
        token: Option<&str>,
        name: &str,
        args: serde_json::Map<String, serde_json::Value>,
    ) -> anyhow::Result<serde_json::Value> {
        // A refused argument is the model's to fix, so it goes back as a tool error, not as an
        // unavailable source.
        let (tool, pairs) = match self.query_pairs(name, &args) {
            Ok(resolved) => resolved,
            Err(msg) => {
                return Ok(serde_json::json!({
                    "content": [{ "type": "text", "text": msg }],
                    "isError": true,
                }));
            }
        };
        let url = format!("{}{}", base.trim_end_matches('/'), tool.path);

        let mut request = client.get(url).query(&pairs);
        if let Some(token) = token {
            match self.auth {
                AuthScheme::Bearer => {
                    request = request.bearer_auth(token);
                }
                AuthScheme::GenieKey => {
                    let mut value =
                        reqwest::header::HeaderValue::from_str(&format!("GenieKey {token}"))
                            .map_err(|_| anyhow::anyhow!("token is not a valid header value"))?;
                    value.set_sensitive(true);
                    request = request.header(reqwest::header::AUTHORIZATION, value);
                }
            }
        }

        let mut response = request.send().await?;
        let status = response.status();

        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > MAX_BODY {
                anyhow::bail!("response body exceeds {MAX_BODY} bytes");
            }
            bytes.extend_from_slice(&chunk);
        }

        let full = String::from_utf8_lossy(&bytes).into_owned();
        let text = if status.is_success() {
            full
        } else {
            let truncated: String = full.chars().take(500).collect();
            format!("HTTP {}: {}", status.as_u16(), truncated)
        };

        Ok(serde_json::json!({
            "content": [{
                "type": "text",
                "text": text
            }],
            "isError": !status.is_success(),
        }))
    }
}

/// A shared HTTP client: no redirects, because a redirect would carry the bearer token to another host.
pub fn client() -> anyhow::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn api(tools: Vec<RestTool>) -> RestApi {
        RestApi {
            auth: AuthScheme::Bearer,
            tools,
        }
    }

    #[test]
    fn check_refuses_bad_paths_and_duplicates() {
        let good = RestTool {
            name: "q".into(),
            description: String::new(),
            path: "/api/v1/query_range".into(),
            params: Vec::new(),
        };
        assert!(api(vec![good.clone()]).check().is_ok());

        let bad = |path: &str| RestTool {
            name: "q".into(),
            description: String::new(),
            path: path.into(),
            params: Vec::new(),
        };

        assert!(api(vec![bad("/a/../b")]).check().is_err());
        assert!(api(vec![bad("/a?x=1")]).check().is_err());
        assert!(api(vec![bad("a")]).check().is_err());
        assert!(api(vec![bad("//evil.example/x")]).check().is_err());

        let duplicate = bad("/a");
        assert!(api(vec![duplicate.clone(), duplicate]).check().is_err());
    }

    #[test]
    fn query_pairs_validates_args_and_order() {
        let api = RestApi {
            auth: AuthScheme::Bearer,
            tools: vec![RestTool {
                name: "q".into(),
                description: String::new(),
                path: "/q".into(),
                params: vec![
                    RestParam {
                        name: "b".into(),
                        description: String::new(),
                        required: false,
                    },
                    RestParam {
                        name: "a".into(),
                        description: String::new(),
                        required: true,
                    },
                ],
            }],
        };

        let mut args = serde_json::Map::new();
        args.insert("a".into(), json!(1));
        args.insert("b".into(), json!(true));

        let (tool, pairs) = api.query_pairs("q", &args).unwrap();
        assert_eq!(tool.name, "q");
        assert_eq!(
            pairs,
            vec![
                ("b".to_string(), "true".to_string()),
                ("a".to_string(), "1".to_string())
            ]
        );

        let mut unknown = args.clone();
        unknown.insert("c".into(), json!("x"));
        assert!(api.query_pairs("q", &unknown).unwrap_err().contains("c"));

        let mut missing = serde_json::Map::new();
        missing.insert("b".into(), json!("x"));
        assert!(api.query_pairs("q", &missing).unwrap_err().contains("a"));

        let mut object = serde_json::Map::new();
        object.insert("a".into(), json!({ "x": 1 }));
        assert!(api.query_pairs("q", &object).unwrap_err().contains("a"));
    }

    #[test]
    fn tools_schema_is_closed_and_required() {
        let api = RestApi {
            auth: AuthScheme::Bearer,
            tools: vec![RestTool {
                name: "q".into(),
                description: "d".into(),
                path: "/q".into(),
                params: vec![
                    RestParam {
                        name: "a".into(),
                        description: "da".into(),
                        required: true,
                    },
                    RestParam {
                        name: "b".into(),
                        description: "db".into(),
                        required: false,
                    },
                ],
            }],
        };

        let tools = api.tools();
        assert_eq!(tools.len(), 1);

        let schema = &tools[0].input_schema;
        assert_eq!(schema["additionalProperties"], json!(false));
        assert_eq!(schema["required"], json!(["a"]));
        assert_eq!(schema["properties"]["a"]["type"], json!("string"));
        assert_eq!(schema["properties"]["a"]["description"], json!("da"));

        assert_eq!(tools[0].read_only_hint, Some(true));
        assert_eq!(tools[0].destructive_hint, Some(false));
    }

    #[tokio::test]
    async fn call_does_not_follow_redirects_and_sends_bearer() -> anyhow::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = vec![0; 4096];
            let n = stream.read(&mut buf).await?;
            buf.truncate(n);
            stream
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n",
                )
                .await?;
            Ok::<Vec<u8>, std::io::Error>(buf)
        });

        let api = RestApi {
            auth: AuthScheme::Bearer,
            tools: vec![RestTool {
                name: "query".into(),
                description: String::new(),
                path: "/api/v1/query".into(),
                params: vec![RestParam {
                    name: "query".into(),
                    description: String::new(),
                    required: true,
                }],
            }],
        };

        let client = client()?;
        let mut args = serde_json::Map::new();
        args.insert("query".into(), json!("up"));

        let result = api
            .call(&client, &format!("http://{addr}"), Some("t"), "query", args)
            .await?;

        assert_eq!(result["isError"], json!(true));
        let text = result["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with("HTTP 302"));

        let request = handle.await??;

        let mut bad = serde_json::Map::new();
        bad.insert("other".into(), json!("x"));
        let refused = api
            .call(&client, "http://127.0.0.1:1", None, "query", bad)
            .await?;
        assert_eq!(refused["isError"], json!(true));
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown argument other")
        );
        let request = String::from_utf8_lossy(&request).to_lowercase();
        assert!(request.contains("authorization: bearer t"));
        assert!(request.contains("get /api/v1/query?query=up"));

        Ok(())
    }

    #[tokio::test]
    async fn call_sends_geniekey_when_declared() -> anyhow::Result<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let mut buf = vec![0; 4096];
            let n = stream.read(&mut buf).await?;
            buf.truncate(n);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await?;
            Ok::<Vec<u8>, std::io::Error>(buf)
        });

        let api = RestApi {
            auth: AuthScheme::GenieKey,
            tools: vec![RestTool {
                name: "list_alerts".into(),
                description: String::new(),
                path: "/v2/alerts".into(),
                params: vec![RestParam {
                    name: "query".into(),
                    description: String::new(),
                    required: false,
                }],
            }],
        };

        let client = client()?;
        let mut args = serde_json::Map::new();
        args.insert("query".into(), json!("open"));

        let result = api
            .call(
                &client,
                &format!("http://{addr}"),
                Some("k1"),
                "list_alerts",
                args,
            )
            .await?;

        assert_eq!(result["isError"], json!(false));

        let request = handle.await??;
        let request = String::from_utf8_lossy(&request).to_lowercase();
        assert!(request.contains("authorization: geniekey k1"));
        assert!(!request.contains("bearer"));

        let parsed = serde_json::from_value::<RestApi>(json!({
            "auth": "geniekey",
            "tools": [{ "name": "a", "path": "/a" }]
        }))?;
        assert_eq!(parsed.auth, AuthScheme::GenieKey);

        let parsed_default = serde_json::from_value::<RestApi>(json!({
            "tools": [{ "name": "a", "path": "/a" }]
        }))?;
        assert_eq!(parsed_default.auth, AuthScheme::Bearer);

        Ok(())
    }
}
