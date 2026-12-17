//! Maps to: npm `fast-uri` 3.0.6 — `index.js` `parse`, `serialize`,
//! `resolve`/`resolveComponents`, `lib/utils.js`, `lib/schemes.js` (the
//! http, https, ws, wss, urn and urn:uuid handlers) — Ajv's default
//! `uriResolver`, with Ajv 8.18.0 `compile/resolve.ts` `normalizeId`,
//! `resolveUrl` and `getFullPath`/`_getFullPath` on top.
//!
//! fast-uri records a parse problem in `components.error` without throwing,
//! and Ajv never reads it, so it is not kept. Its IRI-to-URI step for the
//! http and ws schemes calls `URL.domainToASCII`, which neither Node nor Bun
//! defines on the global `URL`; the `TypeError` lands in that same `error`, so
//! the host stays as it was. What does throw is an `Err` with V8's message:
//! `decodeURIComponent` of a malformed fragment (`URIError: URI malformed`),
//! `removeDotSegments`' "Unexpected dot segment condition", and a urn
//! serialization without a namespace id.
//!
//! Deviation: when `removeDotSegments`' segment pattern matches the empty
//! string (a segment holding `\r`, U+2028 or U+2029 after a `/`, which
//! `resolve`'s `skipEscape` unescapes from `%0D`, `%u2028`, `%u2029`), its loop
//! pushes empty segments until V8 throws `RangeError: Invalid array length`
//! (about 17 seconds) and Bun runs out of memory; here that message is thrown
//! at once.

use crate::utils::string_utils::{
    decode_uri_component, encode_uri, js_escape, js_parse_int, js_unescape,
};
use regress::Regex;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::with_flags(pattern, "u").expect("fast-uri pattern")
}

/// `URI_PARSE`.
static URI_PARSE: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^(?:([^#/:?]+):)?(?:\/\/((?:([^#/?@]*)@)?(\[[^#/?\]]+\]|[^#/:?]*)(?::(\d*))?))?([^#?]*)(?:\?([^#]*))?(?:#((?:.|[\n\r])*))?",
    )
});
/// `lib/utils.js` `IPV4_REG`.
static IPV4_REG: LazyLock<Regex> = LazyLock::new(|| {
    regex(
        r"^(?:(?:25[0-5]|2[0-4]\d|1\d{2}|[1-9]\d|\d)\.){3}(?:25[0-5]|2[0-4]\d|1\d{2}|[1-9]\d|\d)$",
    )
});
/// `lib/schemes.js` `URN_REG` (`iu`).
static URN_REG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::with_flags(
        r"([\da-z][\d\-a-z]{0,31}):((?:[\w!$'()*+,\-.:;=@]|%[\da-f]{2})+)",
        "iu",
    )
    .expect("fast-uri pattern")
});
static RDS1: LazyLock<Regex> = LazyLock::new(|| regex(r"^\.\.?\/"));
static RDS2: LazyLock<Regex> = LazyLock::new(|| regex(r"^\/\.(?:\/|$)"));
static RDS3: LazyLock<Regex> = LazyLock::new(|| regex(r"^\/\.\.(?:\/|$)"));
static RDS5: LazyLock<Regex> = LazyLock::new(|| regex(r"^\/?(?:.|\n)*?(?=\/|$)"));

/// A component's port: `parseInt` of the digits, or the digit string itself
/// when that is `NaN` (empty).
#[derive(Clone, Debug, PartialEq)]
enum Port {
    Number(f64),
    Text(String),
}

/// fast-uri's components object; `None` is `undefined`.
#[derive(Clone, Debug, Default)]
struct Components {
    scheme: Option<String>,
    userinfo: Option<String>,
    host: Option<String>,
    port: Option<Port>,
    path: Option<String>,
    query: Option<String>,
    fragment: Option<String>,
    nid: Option<String>,
    nss: Option<String>,
    uuid: Option<String>,
    resource_name: Option<String>,
    secure: Option<bool>,
}

/// The options Ajv passes: none, or `resolve`'s `{ scheme: 'null' }` (whose
/// serialization adds `skipEscape`).
#[derive(Clone, Copy, Default)]
struct Options {
    scheme: Option<&'static str>,
    skip_escape: bool,
}

/// `SCHEMES[name]`. A lookup by an `Object.prototype` name finds a value
/// with none of the handler properties, which reads as no handler.
#[derive(Clone, Copy, PartialEq)]
enum Scheme {
    Http,
    Https,
    Ws,
    Wss,
    Urn,
    UrnUuid,
}

impl Scheme {
    fn lookup(name: &str) -> Option<Self> {
        Some(match name {
            "http" => Self::Http,
            "https" => Self::Https,
            "ws" => Self::Ws,
            "wss" => Self::Wss,
            "urn" => Self::Urn,
            "urn:uuid" => Self::UrnUuid,
            _ => return None,
        })
    }

    fn skip_normalize(self) -> bool {
        matches!(self, Self::Urn | Self::UrnUuid)
    }
}

/// `SCHEMES[(options.scheme || components.scheme || '').toLowerCase()]`.
fn scheme_handler(options: Options, scheme: Option<&str>) -> Option<Scheme> {
    let name = options
        .scheme
        .or(scheme.filter(|scheme| !scheme.is_empty()))
        .unwrap_or_default();
    Scheme::lookup(&name.to_lowercase())
}

fn truthy(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|value| !value.is_empty())
}

/// `index.js` `parse(uri, opts)`.
fn parse(uri: &str, options: Options) -> Result<Components, String> {
    let mut parsed = Components {
        path: Some(String::new()),
        ..Components::default()
    };
    let got_encoding = uri.contains('%');
    let Some(matches) = URI_PARSE.find(uri) else {
        return Ok(parsed);
    };
    let group = |index: usize| matches.group(index).map(|range| uri[range].to_string());
    parsed.scheme = group(1);
    parsed.userinfo = group(3);
    parsed.host = group(4);
    parsed.port = group(5).map(|digits| {
        let port = js_parse_int(&digits, Some(10));
        if port.is_nan() {
            Port::Text(digits)
        } else {
            Port::Number(port)
        }
    });
    parsed.path = Some(group(6).unwrap_or_default());
    parsed.query = group(7);
    parsed.fragment = group(8);

    if let Some(host) = parsed.host.clone().filter(|host| !host.is_empty()) {
        let (ipv4_host, is_ipv4) = normalize_ipv4(&host);
        parsed.host = Some(if is_ipv4 {
            ipv4_host
        } else {
            normalize_ipv6(&ipv4_host).host.to_lowercase()
        });
    }

    let handler = scheme_handler(options, parsed.scheme.as_deref());
    // The IRI → URI step's `URL.domainToASCII` throws into
    // `components.error`: the host is unchanged.

    if !handler.is_some_and(Scheme::skip_normalize) {
        if got_encoding && let Some(scheme) = &parsed.scheme {
            parsed.scheme = Some(js_unescape(scheme));
        }
        if got_encoding && let Some(host) = &parsed.host {
            parsed.host = Some(js_unescape(host));
        }
        if let Some(path) = parsed.path.as_deref().filter(|path| !path.is_empty()) {
            parsed.path = Some(js_escape(&js_unescape(path)));
        }
        if let Some(fragment) = parsed
            .fragment
            .as_deref()
            .filter(|fragment| !fragment.is_empty())
        {
            let decoded = decode_uri_component(fragment).ok_or("URI malformed")?;
            parsed.fragment = Some(encode_uri(&decoded));
        }
    }

    match handler {
        Some(Scheme::Ws | Scheme::Wss) => ws_parse(&mut parsed),
        Some(Scheme::Urn) => urn_parse(&mut parsed, options),
        _ => {}
    }
    Ok(parsed)
}

/// `lib/schemes.js` `isSecure`.
fn is_secure(components: &Components) -> bool {
    components.secure.unwrap_or_else(|| {
        components
            .scheme
            .as_deref()
            .unwrap_or("undefined")
            .to_lowercase()
            == "wss"
    })
}

/// `lib/schemes.js` `wsParse`.
fn ws_parse(components: &mut Components) {
    components.secure = Some(is_secure(components));
    let path = components
        .path
        .clone()
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| "/".to_string());
    let query = match &components.query {
        Some(query) if !query.is_empty() => format!("?{query}"),
        _ => String::new(),
    };
    components.resource_name = Some(format!("{path}{query}"));
    components.path = None;
    components.query = None;
}

/// `lib/schemes.js` `urnParse` (and `urnuuidParse`).
fn urn_parse(components: &mut Components, options: Options) {
    let Some(path) = components.path.clone().filter(|path| !path.is_empty()) else {
        return;
    };
    let Some(matches) = URN_REG.find(&path) else {
        return;
    };
    let scheme = options
        .scheme
        .map(str::to_string)
        .or_else(|| {
            components
                .scheme
                .clone()
                .filter(|scheme| !scheme.is_empty())
        })
        .unwrap_or_else(|| "urn".to_string());
    let nid = matches.group(1).map(|range| path[range].to_lowercase());
    components.nss = matches.group(2).map(|range| path[range].to_string());
    let urn_scheme = format!("{scheme}:{}", nid.as_deref().unwrap_or_default());
    components.nid = nid;
    components.path = None;
    if urn_scheme == "urn:uuid" {
        components.uuid = components.nss.take();
    }
}

/// `index.js` `serialize(cmpts, opts)`.
fn serialize(components: &Components, mut options: Options) -> Result<String, String> {
    let mut components = components.clone();
    let handler = scheme_handler(options, components.scheme.as_deref());
    match handler {
        Some(Scheme::Http | Scheme::Https) => http_serialize(&mut components),
        Some(Scheme::Ws | Scheme::Wss) => ws_serialize(&mut components),
        Some(Scheme::Urn) => {
            urn_serialize(&mut components, options)?;
            options.skip_escape = true;
        }
        _ => {}
    }

    if let Some(path) = &components.path {
        components.path = Some(if !options.skip_escape {
            let escaped = js_escape(path);
            if components.scheme.is_some() {
                escaped.replace("%3A", ":")
            } else {
                escaped
            }
        } else {
            js_unescape(path)
        });
    }

    let mut out = String::new();
    if let Some(scheme) = components
        .scheme
        .as_deref()
        .filter(|scheme| !scheme.is_empty())
    {
        out.push_str(scheme);
        out.push(':');
    }
    let authority = recompose_authority(&components);
    if let Some(authority) = &authority {
        out.push_str("//");
        out.push_str(authority);
        if let Some(path) = &components.path
            && !path.is_empty()
            && !path.starts_with('/')
        {
            out.push('/');
        }
    }
    if let Some(path) = &components.path {
        let mut path = remove_dot_segments(path)?;
        if authority.is_none()
            && let Some(rest) = path.strip_prefix("//")
        {
            path = format!("/%2F{rest}");
        }
        out.push_str(&path);
    }
    if let Some(query) = &components.query {
        out.push('?');
        out.push_str(query);
    }
    if let Some(fragment) = &components.fragment {
        out.push('#');
        out.push_str(fragment);
    }
    Ok(out)
}

/// `lib/schemes.js` `httpSerialize`.
fn http_serialize(components: &mut Components) {
    let secure = components
        .scheme
        .as_deref()
        .unwrap_or("undefined")
        .to_lowercase()
        == "https";
    let default_port = if secure { 443.0 } else { 80.0 };
    if matches!(&components.port, Some(Port::Number(port)) if *port == default_port)
        || components.port == Some(Port::Text(String::new()))
    {
        components.port = None;
    }
    if !truthy(&components.path) {
        components.path = Some("/".to_string());
    }
}

/// `lib/schemes.js` `wsSerialize`.
fn ws_serialize(components: &mut Components) {
    let default_port = if is_secure(components) { 443.0 } else { 80.0 };
    if matches!(&components.port, Some(Port::Number(port)) if *port == default_port)
        || components.port == Some(Port::Text(String::new()))
    {
        components.port = None;
    }
    if let Some(secure) = components.secure.take() {
        components.scheme = Some(if secure { "wss" } else { "ws" }.to_string());
    }
    if let Some(resource_name) = components
        .resource_name
        .take()
        .filter(|name| !name.is_empty())
    {
        let mut parts = resource_name.split('?');
        let path = parts.next().unwrap_or_default();
        components.path = (!path.is_empty() && path != "/").then(|| path.to_string());
        components.query = parts.next().map(str::to_string);
    }
    components.fragment = None;
}

/// `lib/schemes.js` `urnSerialize` (and `urnuuidSerialize`).
fn urn_serialize(components: &mut Components, options: Options) -> Result<(), String> {
    let scheme = options
        .scheme
        .map(str::to_string)
        .or_else(|| {
            components
                .scheme
                .clone()
                .filter(|scheme| !scheme.is_empty())
        })
        .unwrap_or_else(|| "urn".to_string());
    let nid = components
        .nid
        .as_deref()
        .ok_or("Cannot read properties of undefined (reading 'toLowerCase')")?
        .to_lowercase();
    if format!("{scheme}:{nid}") == "urn:uuid" {
        components.nss = Some(components.uuid.clone().unwrap_or_default().to_lowercase());
    }
    let nss = components.nss.as_deref().unwrap_or("undefined");
    components.path = Some(format!("{nid}:{nss}"));
    Ok(())
}

/// `lib/utils.js` `recomposeAuthority`.
fn recompose_authority(components: &Components) -> Option<String> {
    let mut tokens = Vec::new();
    if let Some(userinfo) = &components.userinfo {
        tokens.push(userinfo.clone());
        tokens.push("@".to_string());
    }
    if let Some(host) = &components.host {
        let unescaped = js_unescape(host);
        let (ipv4_host, is_ipv4) = normalize_ipv4(&unescaped);
        tokens.push(if is_ipv4 {
            ipv4_host
        } else {
            let ipv6 = normalize_ipv6(&ipv4_host);
            if ipv6.is_ipv6 {
                format!("[{}]", ipv6.escaped_host)
            } else {
                host.clone()
            }
        });
    }
    match &components.port {
        Some(Port::Number(port)) => tokens.push(format!(":{}", super::compile::js_number(*port))),
        Some(Port::Text(port)) => tokens.push(format!(":{port}")),
        None => {}
    }
    (!tokens.is_empty()).then(|| tokens.concat())
}

/// `index.js` `resolveComponents(base, relative, options, true)`.
fn resolve_components(base: &Components, relative: &Components) -> Result<Components, String> {
    let mut target = Components::default();
    if truthy(&relative.scheme) {
        target.scheme = relative.scheme.clone();
        target.userinfo = relative.userinfo.clone();
        target.host = relative.host.clone();
        target.port = relative.port.clone();
        target.path = Some(remove_dot_segments(
            relative.path.as_deref().unwrap_or_default(),
        )?);
        target.query = relative.query.clone();
    } else {
        if relative.userinfo.is_some() || relative.host.is_some() || relative.port.is_some() {
            target.userinfo = relative.userinfo.clone();
            target.host = relative.host.clone();
            target.port = relative.port.clone();
            target.path = Some(remove_dot_segments(
                relative.path.as_deref().unwrap_or_default(),
            )?);
            target.query = relative.query.clone();
        } else {
            if !truthy(&relative.path) {
                target.path = base.path.clone();
                target.query = relative.query.clone().or_else(|| base.query.clone());
            } else {
                let relative_path = relative.path.as_deref().unwrap_or_default();
                let path = if relative_path.starts_with('/') {
                    relative_path.to_string()
                } else if (base.userinfo.is_some() || base.host.is_some() || base.port.is_some())
                    && !truthy(&base.path)
                {
                    format!("/{relative_path}")
                } else if !truthy(&base.path) {
                    relative_path.to_string()
                } else {
                    let base_path = base.path.as_deref().unwrap_or_default();
                    let directory = base_path
                        .rfind('/')
                        .map_or("", |index| &base_path[..=index]);
                    format!("{directory}{relative_path}")
                };
                target.path = Some(remove_dot_segments(&path)?);
                target.query = relative.query.clone();
            }
            target.userinfo = base.userinfo.clone();
            target.host = base.host.clone();
            target.port = base.port.clone();
        }
        target.scheme = base.scheme.clone();
    }
    target.fragment = relative.fragment.clone();
    Ok(target)
}

/// `lib/utils.js` `removeDotSegments`.
fn remove_dot_segments(input: &str) -> Result<String, String> {
    let mut input = input.to_string();
    let mut output: Vec<String> = Vec::new();
    while !input.is_empty() {
        if let Some(found) = RDS1.find(&input) {
            input = input[found.end()..].to_string();
        } else if let Some(found) = RDS2.find(&input) {
            input = format!("/{}", &input[found.end()..]);
        } else if let Some(found) = RDS3.find(&input) {
            input = format!("/{}", &input[found.end()..]);
            output.pop();
        } else if input == "." || input == ".." {
            input.clear();
        } else {
            match RDS5.find(&input) {
                Some(found) if found.end() > 0 => {
                    output.push(input[..found.end()].to_string());
                    input = input[found.end()..].to_string();
                }
                // An empty match never consumes input (see the module doc).
                Some(_) => return Err("Invalid array length".to_string()),
                None => return Err("Unexpected dot segment condition".to_string()),
            }
        }
    }
    Ok(output.concat())
}

/// `lib/utils.js` `normalizeIPv4`: the address with leading zeros stripped,
/// and whether it is one.
fn normalize_ipv4(host: &str) -> (String, bool) {
    if host.matches('.').count() < 3 {
        return (host.to_string(), false);
    }
    match IPV4_REG.find(host) {
        Some(found) if !found.range.is_empty() => {
            (strip_leading_zeros(&host[found.range], '.'), true)
        }
        _ => (host.to_string(), false),
    }
}

/// `lib/utils.js` `stripLeadingZeros`.
fn strip_leading_zeros(text: &str, token: char) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut skip = true;
    for (index, &ch) in chars.iter().enumerate() {
        if ch == '0' && skip {
            if chars.get(index + 1) == Some(&token) || index + 1 == chars.len() {
                out.push(ch);
                skip = false;
            }
        } else {
            skip = ch == token;
            out.push(ch);
        }
    }
    out
}

struct Ipv6 {
    host: String,
    escaped_host: String,
    is_ipv6: bool,
}

/// `lib/utils.js` `normalizeIPv6`.
fn normalize_ipv6(host: &str) -> Ipv6 {
    let unchanged = || Ipv6 {
        host: host.to_string(),
        escaped_host: host.to_string(),
        is_ipv6: false,
    };
    if host.matches(':').count() < 2 {
        return unchanged();
    }
    let Some((address, zone)) = get_ipv6(host) else {
        return unchanged();
    };
    let (mut host, mut escaped_host) = (address.clone(), address);
    if !zone.is_empty() {
        host.push('%');
        host.push_str(&zone);
        escaped_host.push_str("%25");
        escaped_host.push_str(&zone);
    }
    Ipv6 {
        host,
        escaped_host,
        is_ipv6: true,
    }
}

/// `lib/utils.js` `stringArrayToHexStripped(input)`: `None` for a non-hex
/// character.
fn hex_stripped(input: &[char]) -> Option<String> {
    let mut acc = String::new();
    let mut strip = true;
    for &ch in input {
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        if ch != '0' && strip {
            strip = false;
        }
        if !strip {
            acc.push(ch);
        }
    }
    Some(acc)
}

/// `lib/utils.js` `getIPV6`: the address and zone, `None` on `error`.
fn get_ipv6(input: &str) -> Option<(String, String)> {
    let chars: Vec<char> = input.chars().collect();
    let mut token_count = 0;
    let mut address: Vec<String> = Vec::new();
    let mut buffer: Vec<char> = Vec::new();
    let mut zone = String::new();
    let mut is_zone = false;
    let mut end_ipv6_encountered = false;
    let mut end_ipv6 = false;
    let mut error = false;

    // `consume`: false (with `error` set) when the buffer is not hex.
    let consume = |buffer: &mut Vec<char>, address: &mut Vec<String>, is_zone: bool| -> bool {
        if !buffer.is_empty() {
            if !is_zone {
                match hex_stripped(buffer) {
                    Some(hex) => address.push(hex),
                    None => return false,
                }
            }
            buffer.clear();
        }
        true
    };

    for (index, &cursor) in chars.iter().enumerate() {
        if cursor == '[' || cursor == ']' {
            continue;
        }
        if cursor == ':' {
            if end_ipv6_encountered {
                end_ipv6 = true;
            }
            if !consume(&mut buffer, &mut address, is_zone) {
                error = true;
                break;
            }
            token_count += 1;
            address.push(":".to_string());
            if token_count > 7 {
                error = true;
                break;
            }
            if index >= 1 && chars[index - 1] == ':' {
                end_ipv6_encountered = true;
            }
            continue;
        } else if cursor == '%' {
            if !consume(&mut buffer, &mut address, is_zone) {
                error = true;
                break;
            }
            is_zone = true;
        } else {
            buffer.push(cursor);
            continue;
        }
    }
    if !buffer.is_empty() {
        if is_zone {
            zone = buffer.iter().collect();
        } else if end_ipv6 {
            address.push(buffer.iter().collect());
        } else {
            // `undefined` joins as the empty string.
            address.push(hex_stripped(&buffer).unwrap_or_default());
        }
    }
    (!error).then(|| (address.concat(), zone))
}

/// `index.js` `resolve(baseURI, relativeURI)`: both parsed with
/// `{ scheme: 'null' }`, the target serialized with `skipEscape`.
pub(super) fn resolve(base: &str, relative: &str) -> Result<String, String> {
    let options = Options {
        scheme: Some("null"),
        skip_escape: false,
    };
    let base = parse(base, options)?;
    let relative = parse(relative, options)?;
    let target = resolve_components(&base, &relative)?;
    serialize(
        &target,
        Options {
            skip_escape: true,
            ..options
        },
    )
}

/// Maps to: `resolve.ts` `normalizeId`: a trailing `#` or `#/` dropped.
pub(super) fn normalize_id(id: &str) -> String {
    id.strip_suffix("#/")
        .or_else(|| id.strip_suffix('#'))
        .unwrap_or(id)
        .to_string()
}

/// Maps to: `resolve.ts` `resolveUrl(resolver, baseId, id)`.
pub(super) fn resolve_url(base_id: &str, id: &str) -> Result<String, String> {
    resolve(base_id, &normalize_id(id))
}

/// A reference as `resolveSchema` reads it: `_getFullPath` of
/// `uriResolver.parse(ref)` — the serialization up to its fragment, then `#`
/// — and that parse's fragment.
pub(super) fn parse_reference(reference: &str) -> Result<(String, Option<String>), String> {
    let parsed = parse(reference, Options::default())?;
    let serialized = serialize(&parsed, Options::default())?;
    let full_path = format!("{}#", serialized.split('#').next().unwrap_or_default());
    Ok((full_path, parsed.fragment))
}

/// Maps to: `resolve.ts` `getFullPath(resolver, id, normalize)`.
pub(super) fn get_full_path(id: &str, normalize: bool) -> Result<String, String> {
    let id = if normalize {
        normalize_id(id)
    } else {
        id.to_string()
    };
    parse_reference(&id).map(|(full_path, _)| full_path)
}
