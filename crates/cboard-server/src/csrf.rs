//! Cross-site protection (packages/api/src/guard.ts). A state-changing request needs a same-origin
//! proof: an `Origin` in the allow-list or, with no Origin, `Sec-Fetch-Site: same-origin`.
//! `Sec-Fetch-Site: cross-site` is refused for every method. The CSRF header is checked separately.

use axum::http::HeaderMap;

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// True when the request may proceed.
pub fn same_site(headers: &HeaderMap, mutating: bool, allowed_origins: &[String]) -> bool {
    let fetch_site = header(headers, "sec-fetch-site");
    if fetch_site == Some("cross-site") {
        return false;
    }
    if !mutating {
        return true;
    }
    match header(headers, "origin") {
        Some(origin) => allowed_origins.iter().any(|o| o == origin),
        None => fetch_site == Some("same-origin"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn h(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, HeaderValue::from_static(v));
        }
        m
    }
    fn allowed() -> Vec<String> {
        vec!["http://127.0.0.1:5393".to_owned()]
    }

    #[test]
    fn verdicts() {
        let a = allowed();
        assert!(same_site(&h(&[]), false, &a), "plain GET");
        assert!(!same_site(
            &h(&[("sec-fetch-site", "cross-site")]),
            false,
            &a
        ));
        assert!(same_site(
            &h(&[("origin", "http://127.0.0.1:5393")]),
            true,
            &a
        ));
        assert!(!same_site(
            &h(&[("origin", "http://evil.example")]),
            true,
            &a
        ));
        assert!(
            !same_site(&h(&[]), true, &a),
            "no Origin, no Sec-Fetch-Site"
        );
        assert!(same_site(
            &h(&[("sec-fetch-site", "same-origin")]),
            true,
            &a
        ));
        assert!(!same_site(&h(&[("sec-fetch-site", "same-site")]), true, &a));
    }
}
