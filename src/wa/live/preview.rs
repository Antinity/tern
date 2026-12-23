//! Link previews: fetches a page and reads its title, description and picture.
//!
//! The parser is deliberately small. It reads `<meta>` and `<title>` tags and ignores the rest,
//! which is all a preview needs and leaves nothing to go wrong in a hostile page.

use std::net::IpAddr;
use std::time::Duration;

use whatsapp_rust::http::{HttpClient, HttpRequest, UreqHttpClient};

const PAGE_LIMIT: u64 = 1_000_000;
const IMAGE_LIMIT: u64 = 3_000_000;

#[derive(Debug, Default, PartialEq)]
pub struct Preview {
    pub title: String,
    pub description: String,
    pub image: Option<String>,
}

/// The preview of `url` with its picture, or nothing when the page has none or is too slow.
pub async fn fetch(url: &str) -> Option<(Preview, Option<Vec<u8>>)> {
    let page = tokio::time::timeout(Duration::from_secs(4), page(url)).await.ok().flatten()?;
    let image = match page.image.as_deref().and_then(|i| absolute(url, i)) {
        Some(src) => tokio::time::timeout(Duration::from_secs(4), get(&src, IMAGE_LIMIT)).await.ok().flatten().map(|r| r.1),
        None => None,
    };
    Some((page, image))
}

async fn page(url: &str) -> Option<Preview> {
    let mut url = url.to_owned();
    // The client reports redirects without following them or naming their target, so the likely
    // ones are tried: the link in the redirect's body, then https.
    for _ in 0..3 {
        let (status, body) = get(&url, PAGE_LIMIT).await?;
        let html = String::from_utf8_lossy(&body).into_owned();
        if !(300..400).contains(&status) {
            return Some(parse(&html)).filter(|p| !p.title.is_empty());
        }
        let next = redirect(&html).and_then(|to| absolute(&url, &to)).or_else(|| {
            url.strip_prefix("http://").map(|rest| format!("https://{rest}"))
        })?;
        if next == url {
            return None;
        }
        url = next;
    }
    None
}

async fn get(url: &str, limit: u64) -> Option<(u16, Vec<u8>)> {
    if !is_public(url) || !leads_outside(url).await {
        return None;
    }
    let request = HttpRequest::get(url)
        .with_header("User-Agent", "Mozilla/5.0 (compatible; Tern link preview)")
        .with_header("Accept", "text/html,application/xhtml+xml,image/*;q=0.8");
    let response = UreqHttpClient::new().with_max_body_bytes(limit).execute(request).await.ok()?;
    (response.status_code < 400).then_some((response.status_code, response.body))
}

/// Only web addresses outside this computer and its network: a page must not be able to point
/// its picture at the router.
fn is_public(url: &str) -> bool {
    let Some(host) = host(url) else { return false };
    let name = host.to_ascii_lowercase();
    if name == "localhost" || name.ends_with(".localhost") || name.ends_with(".local") || name.ends_with(".internal") {
        return false;
    }
    match name.trim_matches(['[', ']']).parse::<IpAddr>() {
        Ok(ip @ IpAddr::V4(_)) => is_global(ip),
        // Few real pages are linked by a bare IPv6 address; none are worth the risk.
        Ok(IpAddr::V6(_)) => false,
        Err(_) => name.contains('.') && !name.ends_with(|c: char| c.is_ascii_digit()),
    }
}

/// The same for what the name stands for: anybody can publish a name that points at your router.
async fn leads_outside(url: &str) -> bool {
    let Some(host) = host(url) else { return false };
    let Ok(found) = tokio::net::lookup_host((host, 443)).await else { return false };
    let mut found = found.peekable();
    found.peek().is_some() && found.all(|a| is_global(a.ip()))
}

fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // 100.64 to 100.127 is what providers use inside their own networks.
            let shared = a == 100 && (64..128).contains(&b);
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast() || a == 0 || shared)
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(ip) => is_global(ip.into()),
            None => !(ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_unique_local() || ip.is_unicast_link_local()),
        },
    }
}

fn host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?;
    if host.starts_with('[') {
        return host.split_inclusive(']').next();
    }
    host.split(':').next().filter(|h| !h.is_empty())
}

/// Resolves an address found in a page against the page's own.
fn absolute(base: &str, link: &str) -> Option<String> {
    if link.starts_with("https://") || link.starts_with("http://") {
        return Some(link.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if let Some(rest) = link.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    if link.contains("://") || link.starts_with("data:") || link.is_empty() {
        return None;
    }
    if link.starts_with('/') {
        return Some(format!("{scheme}://{authority}{link}"));
    }
    let path = rest[authority.len()..].split(['?', '#']).next().unwrap_or_default();
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    Some(format!("{scheme}://{authority}{dir}/{link}"))
}

fn redirect(html: &str) -> Option<String> {
    tags(html).find(|(name, _)| name == "a").and_then(|(_, attributes)| attribute(attributes, "href"))
}

pub fn parse(html: &str) -> Preview {
    let mut p = Preview::default();
    let (mut fallback, mut plain) = (String::new(), String::new());
    for (name, attributes) in tags(html) {
        if name == "title" && fallback.is_empty() {
            let start = attributes.as_ptr() as usize - html.as_ptr() as usize + attributes.len();
            let text = html[start..].trim_start_matches('>');
            fallback = clean(text.split('<').next().unwrap_or_default());
        }
        if name != "meta" {
            continue;
        }
        let Some(key) = attribute(attributes, "property").or_else(|| attribute(attributes, "name")) else { continue };
        let Some(value) = attribute(attributes, "content").map(|v| clean(&v)).filter(|v| !v.is_empty()) else { continue };
        match key.to_ascii_lowercase().as_str() {
            "og:title" => p.title = value,
            "og:description" => p.description = value,
            "description" => plain = value,
            "og:image" | "og:image:url" | "og:image:secure_url" if p.image.is_none() => p.image = Some(value),
            _ => {}
        }
    }
    if p.title.is_empty() {
        p.title = fallback;
    }
    if p.description.is_empty() {
        p.description = plain;
    }
    p.title = p.title.chars().take(200).collect();
    p.description = p.description.chars().take(400).collect();
    p
}

/// Every opening tag as its lower-case name and the text of its attributes.
fn tags(html: &str) -> impl Iterator<Item = (String, &str)> {
    let mut rest = html;
    std::iter::from_fn(move || {
        loop {
            let open = rest.find('<')?;
            rest = &rest[open + 1..];
            let length = rest.find(|c: char| !c.is_ascii_alphanumeric()).unwrap_or(rest.len());
            if length == 0 {
                continue;
            }
            let (name, after) = rest.split_at(length);
            // A `>` inside a quoted value does not end the tag.
            let mut quote = None;
            let end = after
                .find(|c: char| match quote {
                    Some(q) => {
                        if c == q {
                            quote = None;
                        }
                        false
                    }
                    None if c == '"' || c == '\'' => {
                        quote = Some(c);
                        false
                    }
                    None => c == '>',
                })
                .unwrap_or(after.len());
            rest = &after[end..];
            return Some((name.to_ascii_lowercase(), &after[..end]));
        }
    })
}

fn attribute(tag: &str, wanted: &str) -> Option<String> {
    let mut rest = tag;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(rest.len());
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            (value, rest) = match after.chars().next() {
                Some(q @ ('"' | '\'')) => after[1..].split_once(q).unwrap_or((&after[1..], "")),
                _ => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            };
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(unescape(value));
        }
    }
}

/// One line of readable text.
fn clean(text: &str) -> String {
    unescape(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest[1..].find(';').filter(|e| *e <= 8).map(|e| &rest[1..1 + e]);
        let decoded = entity.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let number = e.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16),
                    None => number.parse(),
                };
                char::from_u32(code.ok()?)
            }
        });
        match (entity, decoded) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &rest[e.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_open_graph_tags_in_any_shape() {
        let p = parse(
            r#"<html><head><title>Plain</title><META content='A &amp; B > C' property="og:title"/>
               <meta property=og:description content="It&#39;s
               here"><meta property="og:image" content="/a.jpg"></head>"#,
        );
        assert_eq!(p, Preview { title: "A & B > C".into(), description: "It's here".into(), image: Some("/a.jpg".into()) });
    }

    #[test]
    fn falls_back_to_the_title_and_description() {
        let p = parse("<title lang=en>  Caf&eacute; &#x1F41F; </title><meta name=description content=Fish>");
        assert_eq!((p.title.as_str(), p.description.as_str()), ("Caf&eacute; 🐟", "Fish"));
    }

    #[test]
    fn broken_pages_do_not_panic() {
        for html in ["", "<", "<meta", "<meta content=\"", "<title", "<meta property= content=é", "a<é b='", "&#99999999;&"] {
            parse(html);
        }
    }

    #[test]
    fn addresses_resolve_against_the_page() {
        let base = "https://a.example/x/y?q=/z";
        assert_eq!(absolute(base, "/i.png").unwrap(), "https://a.example/i.png");
        assert_eq!(absolute(base, "i.png").unwrap(), "https://a.example/x/i.png");
        assert_eq!(absolute(base, "//b.example/i").unwrap(), "https://b.example/i");
        assert_eq!(absolute(base, "file:///etc/x"), None);
        assert_eq!(redirect("<p>Moved <a href=\"https://b.example/\">here</a>").unwrap(), "https://b.example/");
    }

    #[test]
    fn private_addresses_are_refused() {
        for url in [
            "http://localhost/", "http://192.168.1.1/", "http://127.0.0.1:80/", "http://user@10.0.0.1/", "http://[::1]/",
            "ftp://a.example/", "http://router/", "http://2130706433/", "http://0x7f.1/", "http://169.254.169.254/",
        ] {
            assert!(!is_public(url), "{url}");
        }
        assert!(is_public("https://example.com:8443/a@b"));
        for ip in ["::1", "fe80::1", "fd00::1", "::ffff:10.0.0.1", "100.100.0.1", "0.1.2.3", "224.0.0.1"] {
            assert!(!is_global(ip.parse().unwrap()), "{ip}");
        }
        assert!(is_global("2606:4700::1111".parse().unwrap()) && is_global("1.1.1.1".parse().unwrap()));
    }

    #[tokio::test]
    async fn names_that_lead_home_are_refused() {
        // It passes for a name in the web, and Windows answers it with this computer.
        assert!(is_public("http://localhost./"));
        assert!(!leads_outside("http://localhost./").await);
        assert!(!leads_outside("http://192.168.1.1/").await);
    }
}
