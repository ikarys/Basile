use std::collections::{BTreeMap, HashSet};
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
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthScheme {
    #[default]
    Bearer,
    GenieKey,
    /// OAuth2 client credentials against Microsoft Entra ID; the source's token is the client secret.
    Azure {
        tenant: String,
        client_id: String,
    },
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
    /// Query pairs sent on every call; the model cannot set or override them (an Azure `api-version`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fixed_query: BTreeMap<String, String>,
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

/// A declared tool, its resolved path, and the query pairs of one call to it.
pub type Resolved<'a> = (&'a RestTool, String, Vec<(String, String)>);

/// A hostile server must not fill memory.
const MAX_BODY: usize = 8 * 1024 * 1024;

impl RestApi {
    /// Validate the declaration; the message names the first problem.
    pub fn check(&self) -> Result<(), String> {
        if self.tools.is_empty() || self.tools.len() > 64 {
            return Err("tools must have 1..=64 entries".into());
        }

        if let AuthScheme::Azure { tenant, client_id } = &self.auth {
            if !azure_identifier_ok(tenant) {
                return Err("auth: tenant must be 1..=64 characters of [A-Za-z0-9.-]".into());
            }
            if !azure_identifier_ok(client_id) {
                return Err("auth: client_id must be 1..=64 characters of [A-Za-z0-9.-]".into());
            }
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
                if !param_name_ok(&param.name) {
                    return Err(format!(
                        "tool {}: param {}: name must match [A-Za-z0-9_.\\[\\]$-]+",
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

            if tool.fixed_query.len() > 16 {
                return Err(format!(
                    "tool {}: at most 16 fixed_query entries",
                    tool.name
                ));
            }
            for (key, value) in &tool.fixed_query {
                if !param_name_ok(key) {
                    return Err(format!(
                        "tool {}: fixed query key {key} must match [A-Za-z0-9_.\\[\\]$-]+",
                        tool.name
                    ));
                }
                if value.chars().count() > 256 || value.chars().any(char::is_control) {
                    return Err(format!(
                        "tool {}: fixed query value for {key} must be at most 256 characters without control characters",
                        tool.name
                    ));
                }
                if seen_params.contains(key.as_str()) {
                    return Err(format!(
                        "tool {}: fixed query key {key} is also a param",
                        tool.name
                    ));
                }
            }

            let path_placeholders =
                placeholders(&tool.path).map_err(|msg| format!("tool {}: {msg}", tool.name))?;
            let mut seen_placeholders = HashSet::new();
            for placeholder in path_placeholders {
                if !param_name_ok(placeholder) {
                    return Err(format!(
                        "tool {}: placeholder {placeholder} must match [A-Za-z0-9_.\\[\\]$-]+",
                        tool.name
                    ));
                }
                if !seen_placeholders.insert(placeholder.to_string()) {
                    return Err(format!(
                        "tool {}: placeholder {placeholder} appears more than once",
                        tool.name
                    ));
                }
                match tool.params.iter().find(|param| param.name == placeholder) {
                    Some(param) if param.required => {}
                    Some(_) => {
                        return Err(format!(
                            "tool {}: placeholder {placeholder} must be a required param",
                            tool.name
                        ));
                    }
                    None => {
                        return Err(format!(
                            "tool {}: placeholder {placeholder} is not a declared param",
                            tool.name
                        ));
                    }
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

    /// Resolve a tool call into the declared tool, its path with the placeholders filled, and its query pairs (fixed pairs first).
    pub fn resolve(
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

        let path_placeholders =
            placeholders(&tool.path).map_err(|msg| format!("tool {name}: {msg}"))?;
        let placeholder_set: HashSet<&str> = path_placeholders.iter().copied().collect();

        let mut path = String::with_capacity(tool.path.len());
        let mut last = 0;
        for (i, c) in tool.path.char_indices() {
            if c == '{' {
                path.push_str(&tool.path[last..i]);
                let close = tool.path[i + 1..]
                    .find('}')
                    .ok_or_else(|| format!("tool {name}: unmatched {{"))?;
                let param_name = &tool.path[i + 1..i + 1 + close];
                let value = args.get(param_name).ok_or_else(|| {
                    format!("tool {name}: missing required argument {param_name}")
                })?;
                let text = match value {
                    serde_json::Value::String(text) => text.clone(),
                    serde_json::Value::Number(number) => number.to_string(),
                    serde_json::Value::Bool(boolean) => boolean.to_string(),
                    serde_json::Value::Null => {
                        return Err(format!(
                            "tool {name}: missing required argument {param_name}"
                        ));
                    }
                    _ => {
                        return Err(format!(
                            "tool {name}: argument {param_name} must be a string, number, bool, or null"
                        ));
                    }
                };
                path.push_str(
                    &path_segment(&text)
                        .map_err(|msg| format!("tool {name}: argument {param_name}: {msg}"))?,
                );
                last = i + 1 + close + 1;
            }
        }
        path.push_str(&tool.path[last..]);

        let mut pairs = Vec::new();
        for (key, value) in &tool.fixed_query {
            pairs.push((key.clone(), value.clone()));
        }
        for param in &tool.params {
            if placeholder_set.contains(param.name.as_str()) {
                continue;
            }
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

        Ok((tool, path, pairs))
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
        let (_, path, pairs) = match self.resolve(name, &args) {
            Ok(resolved) => resolved,
            Err(msg) => {
                return Ok(serde_json::json!({
                    "content": [{ "type": "text", "text": msg }],
                    "isError": true,
                }));
            }
        };
        let url = format!("{}{}", base.trim_end_matches('/'), path);

        let mut request = client.get(url).query(&pairs);
        if let Some(token) = token {
            match &self.auth {
                AuthScheme::Bearer | AuthScheme::Azure { .. } => {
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

fn param_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']' | '$' | '-'))
}

fn azure_identifier_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
}

fn placeholders(path: &str) -> Result<Vec<&str>, String> {
    let mut names = Vec::new();
    let mut in_placeholder = false;
    let mut start = 0;
    for (i, c) in path.char_indices() {
        if in_placeholder {
            match c {
                '}' => {
                    let name = &path[start..i];
                    if name.is_empty() {
                        return Err("empty placeholder".into());
                    }
                    names.push(name);
                    in_placeholder = false;
                }
                '{' => return Err("nested placeholder".into()),
                _ => {}
            }
        } else if c == '{' {
            in_placeholder = true;
            start = i + 1;
        } else if c == '}' {
            return Err("unmatched }".into());
        }
    }
    if in_placeholder {
        return Err("unmatched {".into());
    }
    Ok(names)
}

fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn path_segment(value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err("must not be empty".into());
    }
    if value == "." || value == ".." {
        return Err("must not be . or ..".into());
    }
    if value.contains('/') || value.contains('\\') {
        return Err("must not contain / or \\".into());
    }
    if value.chars().any(char::is_control) {
        return Err("must not contain a control character".into());
    }
    if value.chars().count() > 256 {
        return Err("must be at most 256 characters".into());
    }
    Ok(percent_encode(value))
}

/// The default Microsoft Entra ID host.
pub const AZURE_AUTHORITY: &str = "https://login.microsoftonline.com";

/// Exchange Azure client credentials for an access token on `authority` (the Entra ID host,
/// `https://login.microsoftonline.com` outside tests); returns the token and its lifetime.
pub async fn azure_token(
    client: &reqwest::Client,
    authority: &str,
    tenant: &str,
    client_id: &str,
    secret: &str,
    scope: &str,
) -> anyhow::Result<(String, Duration)> {
    let url = format!("{authority}/{tenant}/oauth2/v2.0/token");
    let body = format!(
        "grant_type={}&client_id={}&client_secret={}&scope={}",
        percent_encode("client_credentials"),
        percent_encode(client_id),
        percent_encode(secret),
        percent_encode(scope)
    );

    let mut response = client
        .post(url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        anyhow::bail!("azure token: HTTP {}", status.as_u16());
    }

    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > 64 * 1024 {
            anyhow::bail!("azure token: response body exceeds 64 KiB");
        }
        bytes.extend_from_slice(&chunk);
    }

    let parsed: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("azure token: malformed response"))?;
    let access_token = parsed["access_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("azure token: malformed response"))?
        .to_string();
    let expires_in = parsed["expires_in"]
        .as_u64()
        .ok_or_else(|| anyhow::anyhow!("azure token: malformed response"))?;

    Ok((access_token, Duration::from_secs(expires_in)))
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

    fn tool(path: &str, params: Vec<RestParam>) -> RestTool {
        RestTool {
            name: "t".into(),
            description: String::new(),
            path: path.into(),
            params,
            fixed_query: BTreeMap::new(),
        }
    }

    fn param(name: &str, required: bool) -> RestParam {
        RestParam {
            name: name.into(),
            description: String::new(),
            required,
        }
    }

    async fn read_until(
        stream: &mut tokio::net::TcpStream,
        marker: &str,
    ) -> std::io::Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;

        let mut buf = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(marker.len()).any(|w| w == marker.as_bytes()) {
                break;
            }
        }
        Ok(buf)
    }

    #[test]
    fn check_refuses_bad_paths_and_duplicates() {
        let good = RestTool {
            name: "q".into(),
            description: String::new(),
            path: "/api/v1/query_range".into(),
            params: Vec::new(),
            fixed_query: BTreeMap::new(),
        };
        assert!(api(vec![good.clone()]).check().is_ok());

        let bad = |path: &str| RestTool {
            name: "q".into(),
            description: String::new(),
            path: path.into(),
            params: Vec::new(),
            fixed_query: BTreeMap::new(),
        };

        assert!(api(vec![bad("/a/../b")]).check().is_err());
        assert!(api(vec![bad("/a?x=1")]).check().is_err());
        assert!(api(vec![bad("a")]).check().is_err());
        assert!(api(vec![bad("//evil.example/x")]).check().is_err());

        let duplicate = bad("/a");
        assert!(api(vec![duplicate.clone(), duplicate]).check().is_err());
    }

    #[test]
    fn check_refuses_bad_placeholders() {
        // Unmatched braces are a declaration bug, not a model argument problem.
        assert!(api(vec![tool("/a/{", Vec::new())]).check().is_err());
        assert!(api(vec![tool("/a/}", Vec::new())]).check().is_err());

        // A placeholder must name a declared required param.
        assert!(api(vec![tool("/a/{name}", Vec::new())]).check().is_err());
        assert!(
            api(vec![tool("/a/{name}", vec![param("name", false)])])
                .check()
                .is_err()
        );

        // Duplicate placeholders would make the resolved path ambiguous.
        assert!(
            api(vec![tool("/a/{name}/{name}", vec![param("name", true)])])
                .check()
                .is_err()
        );

        // Fixed query keys are server-owned and must not shadow model params.
        let mut fixed = BTreeMap::new();
        fixed.insert("name".into(), "1".into());
        let shadow = RestTool {
            name: "t".into(),
            description: String::new(),
            path: "/a".into(),
            params: vec![param("name", true)],
            fixed_query: fixed,
        };
        assert!(api(vec![shadow]).check().is_err());

        // Azure identifiers go into the token URL, so path separators are rejected there.
        let azure = RestApi {
            auth: AuthScheme::Azure {
                tenant: "a/b".into(),
                client_id: "c".into(),
            },
            tools: vec![tool("/a", Vec::new())],
        };
        assert!(azure.check().is_err());

        assert!(
            api(vec![tool("/apps/{name}/tree", vec![param("name", true)])])
                .check()
                .is_ok()
        );
    }

    #[test]
    fn resolve_validates_args_and_order() {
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
                fixed_query: BTreeMap::new(),
            }],
        };

        let mut args = serde_json::Map::new();
        args.insert("a".into(), json!(1));
        args.insert("b".into(), json!(true));

        let (tool, _path, pairs) = api.resolve("q", &args).unwrap();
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
        assert!(api.resolve("q", &unknown).unwrap_err().contains("c"));

        let mut missing = serde_json::Map::new();
        missing.insert("b".into(), json!("x"));
        assert!(api.resolve("q", &missing).unwrap_err().contains("a"));

        let mut object = serde_json::Map::new();
        object.insert("a".into(), json!({ "x": 1 }));
        assert!(api.resolve("q", &object).unwrap_err().contains("a"));
    }

    #[test]
    fn resolve_fills_and_encodes_path_params() {
        let api = RestApi {
            auth: AuthScheme::Bearer,
            tools: vec![tool("/apps/{name}", vec![param("name", true)])],
        };

        let mut args = serde_json::Map::new();
        args.insert("name".into(), json!("my app"));
        let (_, path, pairs) = api.resolve("t", &args).unwrap();
        assert_eq!(path, "/apps/my%20app");
        assert!(pairs.is_empty());

        // Path traversal and SSRF: hostile values must not escape the declared segment.
        for bad in ["../x", "a/b", "..", "", "a\u{0}"] {
            args.insert("name".into(), json!(bad));
            assert!(api.resolve("t", &args).is_err());
        }
    }

    #[test]
    fn fixed_query_comes_first_and_cannot_be_overridden() {
        let mut fixed = BTreeMap::new();
        fixed.insert("api-version".into(), "1".into());
        let api = RestApi {
            auth: AuthScheme::Bearer,
            tools: vec![RestTool {
                name: "t".into(),
                description: String::new(),
                path: "/a".into(),
                params: vec![param("top", false)],
                fixed_query: fixed,
            }],
        };

        let mut args = serde_json::Map::new();
        args.insert("top".into(), json!(5));
        let (_, _, pairs) = api.resolve("t", &args).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("api-version".to_string(), "1".to_string()),
                ("top".to_string(), "5".to_string())
            ]
        );

        let mut bad = serde_json::Map::new();
        bad.insert("api-version".into(), json!("2"));
        assert!(
            api.resolve("t", &bad)
                .unwrap_err()
                .contains("unknown argument api-version")
        );
    }

    #[test]
    fn a_declaration_cannot_ask_for_another_method() {
        // GET only by construction: there is no method field, and an unknown field is refused.
        for json in [
            r#"{"tools":[{"name":"x","path":"/x","method":"POST"}]}"#,
            r#"{"method":"DELETE","tools":[{"name":"x","path":"/x"}]}"#,
        ] {
            assert!(serde_json::from_str::<RestApi>(json).is_err(), "{json}");
        }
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
                fixed_query: BTreeMap::new(),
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
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let request = read_until(&mut stream, "\r\n\r\n").await?;
            stream
                .write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/\r\nContent-Length: 0\r\n\r\n",
                )
                .await?;
            Ok::<Vec<u8>, std::io::Error>(request)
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
                fixed_query: BTreeMap::new(),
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
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let request = read_until(&mut stream, "\r\n\r\n").await?;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await?;
            Ok::<Vec<u8>, std::io::Error>(request)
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
                fixed_query: BTreeMap::new(),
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

    #[tokio::test]
    async fn azure_auth_parses_and_sends_bearer() -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;

        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let request = read_until(&mut stream, "\r\n\r\n").await?;
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await?;
            Ok::<Vec<u8>, std::io::Error>(request)
        });

        let api: RestApi = serde_json::from_value(json!({
            "auth": { "azure": { "tenant": "t1", "client_id": "c1" } },
            "tools": [{ "name": "a", "path": "/a" }]
        }))?;

        let client = client()?;
        let args = serde_json::Map::new();
        let result = api
            .call(&client, &format!("http://{addr}"), Some("tok"), "a", args)
            .await?;

        assert_eq!(result["isError"], json!(false));

        let request = handle.await??;
        let request = String::from_utf8_lossy(&request).to_lowercase();
        assert!(request.contains("authorization: bearer tok"));

        Ok(())
    }

    #[tokio::test]
    async fn azure_token_posts_form_and_hides_errors() -> anyhow::Result<()> {
        use tokio::io::AsyncWriteExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let request = read_until(&mut stream, "scope=").await?;
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 39\r\n\r\n{\"access_token\":\"at\",\"expires_in\":3599}",
                )
                .await?;
            Ok::<Vec<u8>, std::io::Error>(request)
        });

        let client = client()?;
        let (token, lifetime) = azure_token(
            &client,
            &format!("http://{addr}"),
            "t1",
            "c1",
            "s=x",
            "https://example/.default",
        )
        .await?;
        assert_eq!(token, "at");
        assert_eq!(lifetime, Duration::from_secs(3599));

        let request = handle.await??;
        let request = String::from_utf8_lossy(&request).to_lowercase();
        assert!(request.contains("post /t1/oauth2/v2.0/token"));
        assert!(request.contains("grant_type=client_credentials"));
        assert!(request.contains("client_secret=s%3dx"));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let handle = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await?;
            let _request = read_until(&mut stream, "scope=").await?;
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 15\r\n\r\n{\"error\":\"s=x\"}",
                )
                .await?;
            Ok::<(), std::io::Error>(())
        });

        let err = azure_token(
            &client,
            &format!("http://{addr}"),
            "t1",
            "c1",
            "s=x",
            "https://example/.default",
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), "azure token: HTTP 400");
        assert!(!err.to_string().contains("s=x"));
        handle.await??;

        Ok(())
    }
}
