//! Cross-site protection (packages/api/src/guard.ts). A state-changing request needs a same-origin
//! proof: an `Origin` in the allow-list or, with no Origin, `Sec-Fetch-Site: same-origin`.
//! `Sec-Fetch-Site: cross-site` is refused for every method. The CSRF header is checked separately.

use axum::http::HeaderMap;

/// True when the request may proceed.
pub fn same_site(headers: &HeaderMap, mutating: bool, allowed_origins: &[String]) -> bool {
    let mut fetch_site: Option<&str> = None;
    let mut fetch_site_count = 0usize;
    for raw in headers.get_all("sec-fetch-site") {
        let Ok(val) = raw.to_str() else {
            return false;
        };
        if val == "cross-site" {
            return false;
        }
        fetch_site = Some(val);
        fetch_site_count += 1;
    }

    let mut origins = headers.get_all("origin").iter();
    if let Some(first) = origins.next() {
        if origins.next().is_some() {
            return false;
        }
        let Ok(origin) = first.to_str() else {
            return false;
        };
        return allowed_origins.iter().any(|o| o == origin);
    }

    if !mutating {
        return true;
    }
    fetch_site_count == 1 && fetch_site == Some("same-origin")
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
        assert!(
            same_site(&h(&[("origin", "http://127.0.0.1:5393")]), false, &a),
            "same-origin GET"
        );
        assert!(
            !same_site(&h(&[("origin", "http://evil.example")]), false, &a),
            "foreign Origin on GET"
        );
        assert!(!same_site(
            &h(&[("sec-fetch-site", "cross-site")]),
            false,
            &a
        ));
        // Non-UTF-8 Origin or Sec-Fetch-Site must be refused on both GET and mutating requests.
        let mut bad_origin = HeaderMap::new();
        bad_origin.insert("origin", HeaderValue::from_bytes(b"http://\xff").unwrap());
        assert!(!same_site(&bad_origin, false, &a));
        assert!(!same_site(&bad_origin, true, &a));
        let mut bad_fetch = HeaderMap::new();
        bad_fetch.insert("sec-fetch-site", HeaderValue::from_bytes(b"\xff").unwrap());
        assert!(!same_site(&bad_fetch, false, &a));
        // Duplicate Origin or Sec-Fetch-Site headers must not bypass the guard.
        let mut dup_origin = HeaderMap::new();
        dup_origin.append("origin", HeaderValue::from_static("http://127.0.0.1:5393"));
        dup_origin.append("origin", HeaderValue::from_static("http://evil.example"));
        assert!(!same_site(&dup_origin, false, &a));
        assert!(!same_site(&dup_origin, true, &a));
        let mut dup_fetch = HeaderMap::new();
        dup_fetch.append("sec-fetch-site", HeaderValue::from_static("same-origin"));
        dup_fetch.append("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!same_site(&dup_fetch, false, &a));
        assert!(!same_site(&dup_fetch, true, &a));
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
