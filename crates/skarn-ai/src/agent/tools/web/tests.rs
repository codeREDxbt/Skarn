// ---------------------------------------------------------------------------
// Tests — pure functions and fixture HTML only; never a network call.
// ---------------------------------------------------------------------------

#[cfg(test)]
mod cases {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use reqwest::Url;

    use super::super::fetch::{
        decode_entities, percent_decode, strip_html_to_text, truncate_with_notice,
    };
    use super::super::guard::{ip_is_allowed, is_url_allowed, next_hop};
    use super::super::search::{format_hits, parse_brave, parse_ddg_lite, SearchHit};
    use super::super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).expect("valid test URL")
    }

    // ---- guard: schemes and hosts ----

    #[test]
    fn guard_allows_public_http_and_https() {
        assert!(is_url_allowed(&u("http://example.com/page")).is_ok());
        assert!(is_url_allowed(&u("https://example.com:8443/path?q=1")).is_ok());
        assert!(is_url_allowed(&u("http://8.8.8.8/")).is_ok());
        assert!(is_url_allowed(&u("https://[2606:4700::1111]/")).is_ok());
        // an IPv4-mapped IPv6 that maps to a *public* v4 is fine
        assert!(is_url_allowed(&u("http://[::ffff:93.184.216.34]/")).is_ok());
    }

    #[test]
    fn guard_refuses_non_http_schemes() {
        assert!(is_url_allowed(&u("ftp://example.com/file")).is_err());
        assert!(is_url_allowed(&u("file:///etc/passwd")).is_err());
        assert!(is_url_allowed(&u("javascript:alert(1)")).is_err());
        assert!(is_url_allowed(&u("gopher://localhost")).is_err());
    }

    #[test]
    fn guard_refuses_localhost_names() {
        assert!(is_url_allowed(&u("http://localhost/")).is_err());
        assert!(is_url_allowed(&u("http://LOCALHOST:8080/")).is_err());
        assert!(is_url_allowed(&u("https://app.localhost/")).is_err());
    }

    // ---- guard: every §17.2 range, each one refused ----

    #[test]
    fn guard_refuses_every_specified_private_range() {
        let refused = [
            "http://127.0.0.1/",
            "http://127.255.255.254/",
            "http://10.0.0.1/",
            "http://10.255.255.255/",
            "http://172.16.0.1/",
            "http://172.31.255.254/",
            "http://192.168.0.1/",
            "http://192.168.255.255/",
            "http://169.254.0.1/",
            "http://169.254.169.254/", // cloud metadata
            "http://0.0.0.0/",
            "http://100.64.0.1/",      // CGNAT
            "http://192.0.0.9/",       // reserved
            "http://192.0.2.1/",       // TEST-NET-1
            "http://198.18.0.1/",      // benchmarking
            "http://198.51.100.7/",    // TEST-NET-2
            "http://203.0.113.7/",     // TEST-NET-3
            "http://224.0.0.1/",       // multicast
            "http://240.0.0.1/",       // reserved
            "http://255.255.255.255/", // broadcast
        ];
        for url in refused {
            let err = is_url_allowed(&u(url)).unwrap_err();
            assert!(
                err.contains("refused"),
                "wrong refusal message for {url}: {err}"
            );
        }
    }

    #[test]
    fn guard_allows_just_outside_the_private_ranges() {
        for url in [
            "http://9.255.255.255/",
            "http://11.0.0.1/",
            "http://172.15.255.255/",
            "http://172.32.0.1/",
            "http://192.169.0.1/",
            "http://193.0.113.7/",
        ] {
            assert!(is_url_allowed(&u(url)).is_ok(), "should allow {url}");
        }
    }

    #[test]
    fn guard_refuses_v6_special_ranges() {
        for url in [
            "http://[::1]/",
            "http://[::]/",
            "http://[fe80::1]/",
            "http://[fc00::1]/",
            "http://[fd12:3456::1]/",
            "http://[ff02::1]/",
            "http://[2001:db8::1]/",
            // IPv4-mapped IPv6 wrapping a private v4 (the url crate may
            // already fold these to plain IPv4 — both paths refuse).
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:169.254.169.254]/",
            "http://[::ffff:10.0.0.1]/",
        ] {
            assert!(is_url_allowed(&u(url)).is_err(), "should refuse {url}");
        }
    }

    #[test]
    fn guard_ip_literals_mapped_v6() {
        assert!(ip_is_allowed(IpAddr::V4(Ipv4Addr::new(172, 16, 0, 1))).is_err());
        let mapped_private: Ipv6Addr = "::ffff:127.0.0.1".parse().unwrap();
        assert!(ip_is_allowed(IpAddr::V6(mapped_private)).is_err());
        let mapped_public: Ipv6Addr = "::ffff:8.8.8.8".parse().unwrap();
        assert!(ip_is_allowed(IpAddr::V6(mapped_public)).is_ok());
    }

    // ---- guard: redirects re-checked per hop ----

    #[test]
    fn redirect_hop_to_private_target_is_refused() {
        let base = u("https://example.com/article");
        // An attacker-controlled page bounces to internal addresses.
        for location in [
            "http://127.0.0.1:8080/admin",
            "http://169.254.169.254/latest/meta-data/",
            "//10.0.0.5/x",
        ] {
            let hop = next_hop(&base, location).expect("valid hop URL");
            assert!(
                is_url_allowed(&hop).is_err(),
                "should refuse hop {location} -> {hop}"
            );
        }
        // A relative location stays on the (public) origin and is fine.
        let hop = next_hop(&base, "/next/page").expect("valid hop URL");
        assert_eq!(hop.as_str(), "https://example.com/next/page");
        assert!(is_url_allowed(&hop).is_ok());
    }

    // ---- DuckDuckGo Lite parser (fixture HTML, no network) ----

    const DDG_FIXTURE: &str = r#"
<html><head><title>ropey at DuckDuckGo</title></head>
<body>
<table>
<tr>
<td>1.&nbsp;<a rel="nofollow" href="https://docs.rs/ropey/latest/ropey/" class='result-link'>ropey - Rust</a></td>
</tr>
<tr><td colspan="3"><span class='result-snippet'>A fast and robust rope for Rust &amp; other text editing</span></td></tr>
<tr>
<td>2.&nbsp;<a rel="nofollow" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fgithub.com%2Fcessen%2Fropey&amp;rut=deadbeef" class='result-link'>GitHub - cessen/ropey: Rope &lt;data structure&gt;</a></td>
</tr>
<tr>
<td>3.&nbsp;<a rel="nofollow" href="https://example.com/ropey-guide" class='result-link'>The Ropey Guide &amp; Reference</a></td>
</tr>
<tr><td><a href="/lite/?q=ropey&amp;s=20" class='result-link'>More results</a></td></tr>
<tr><td><a href="/about" class="navlink">about DuckDuckGo</a></td></tr>
</table>
</body></html>
"#;

    #[test]
    fn parses_ddg_lite_fixture() {
        let hits = parse_ddg_lite(DDG_FIXTURE);
        assert_eq!(hits.len(), 3, "hits: {hits:?}");
        assert_eq!(hits[0].title, "ropey - Rust");
        assert_eq!(hits[0].url, "https://docs.rs/ropey/latest/ropey/");
        // uddg-wrapped redirect links are unwrapped and percent-decoded.
        assert_eq!(hits[1].url, "https://github.com/cessen/ropey");
        assert_eq!(
            hits[1].title,
            "GitHub - cessen/ropey: Rope <data structure>"
        );
        // Entities in titles are decoded.
        assert_eq!(hits[2].title, "The Ropey Guide & Reference");
        assert_eq!(hits[2].url, "https://example.com/ropey-guide");
    }

    #[test]
    fn parses_ddg_lite_when_there_are_no_results() {
        assert!(parse_ddg_lite("<html><body>No results.</body></html>").is_empty());
        assert!(parse_ddg_lite("").is_empty());
    }

    #[test]
    fn formats_a_numbered_result_list() {
        let hits = vec![
            SearchHit {
                title: "T1".into(),
                url: "https://a.example/1".into(),
            },
            SearchHit {
                title: "T2".into(),
                url: "https://b.example/2".into(),
            },
        ];
        let out = format_hits("ropey", &hits);
        assert!(out.contains("Web search results for \"ropey\""));
        assert!(out.contains("1. T1"));
        assert!(out.contains("https://a.example/1"));
        assert!(out.contains("2. T2"));
        assert!(out.contains("https://b.example/2"));
        assert!(format_hits("nothing", &[])
            .to_lowercase()
            .contains("no results"));
    }

    // ---- Brave parser (fixture JSON, no network) ----

    const BRAVE_FIXTURE: &str = r#"{"web":{"results":[
        {"title":"ropey - crates.io","url":"https://crates.io/crates/ropey","description":"ropey"},
        {"title":"no url","url":"","description":"skipped"},
        {"title":"Docs","url":"https://docs.rs/ropey"}
    ]}}"#;

    #[test]
    fn parses_brave_json_fixture() {
        let hits = parse_brave(BRAVE_FIXTURE).expect("parse ok");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "ropey - crates.io");
        assert_eq!(hits[0].url, "https://crates.io/crates/ropey");
        assert_eq!(hits[1].url, "https://docs.rs/ropey");
        assert!(parse_brave("{}").expect("parse ok").is_empty());
        assert!(parse_brave("not json").is_err());
    }

    // ---- HTML → text ----

    #[test]
    fn strips_html_to_readable_text() {
        let html = r#"<html><head><title>T</title><style>body { color: red }</style></head>
<body><script>var secret = "nope";</script>
<h1>Hello &amp; welcome</h1><p>Some <b>bold</b> text with an <a href="/x">anchor</a>.</p>
<!-- a comment that must vanish -->
</body></html>"#;
        let text = strip_html_to_text(html);
        assert!(
            !text.to_lowercase().contains("secret"),
            "script body dropped: {text}"
        );
        assert!(!text.contains("color"), "style body dropped: {text}");
        assert!(!text.contains("comment"), "comment dropped: {text}");
        assert!(text.contains("Hello & welcome"));
        assert!(text.contains("Some bold text with an anchor."));
    }

    #[test]
    fn keeps_stray_angle_bracket_as_text() {
        assert_eq!(strip_html_to_text("5 < 6 and done"), "5 < 6 and done");
    }

    #[test]
    fn decodes_common_entities() {
        assert_eq!(decode_entities("a &amp; b"), "a & b");
        assert_eq!(decode_entities("&lt;&gt;&quot;&#39;"), "<>\"'");
        assert_eq!(decode_entities("&#65;&#x42;"), "AB");
        assert_eq!(decode_entities("no entities"), "no entities");
        // Malformed (no semicolon) and unknown entities stay verbatim.
        assert_eq!(decode_entities("5 &amp 6"), "5 &amp 6");
        assert_eq!(decode_entities("a & b"), "a & b");
        assert_eq!(decode_entities("&unknown;"), "&unknown;");
    }

    #[test]
    fn percent_decodes_uddg_targets() {
        assert_eq!(
            percent_decode("https%3A%2F%2Fexample.com%2Fa%3Fb%3D1"),
            "https://example.com/a?b=1"
        );
        assert_eq!(percent_decode("a+b"), "a b");
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(percent_decode("bad%2"), "bad%2");
    }

    // ---- 256 KiB truncation ----

    #[test]
    fn truncates_at_the_256_kib_cap_with_a_notice() {
        // At or under the cap: untouched, no notice.
        let exact = "y".repeat(MAX_TEXT_BYTES);
        assert_eq!(truncate_with_notice(&exact, MAX_TEXT_BYTES), exact);
        let small = "x".repeat(100);
        assert_eq!(truncate_with_notice(&small, MAX_TEXT_BYTES), small);

        // Over the cap: cut at the cap, notice appended.
        let big = "x".repeat(MAX_TEXT_BYTES + 50_000);
        let out = truncate_with_notice(&big, MAX_TEXT_BYTES);
        assert!(out.len() > MAX_TEXT_BYTES);
        assert!(out.len() < big.len());
        assert!(out.contains("truncated at the 256 KiB cap"));
        assert!(out.contains(&"x".repeat(1024)));

        // The cut never splits a multi-byte character.
        let multi = "é".repeat(MAX_TEXT_BYTES / 2 + 100);
        let out = truncate_with_notice(&multi, MAX_TEXT_BYTES);
        assert!(out.len() >= MAX_TEXT_BYTES - 1);
        assert!(out.len() < multi.len() + 200);
        assert!(out.contains("truncated at the 256 KiB cap"));
    }

    #[test]
    fn guard_rejects_userinfo_trailing_dot_and_embedded_ipv6_ranges() {
        let blocked = [
            "http://user:secret@example.com/",
            "http://localhost./",
            "http://app.localhost./",
            "http://[::127.0.0.1]/",
            "http://[64:ff9b::169.254.169.254]/",
            "http://[64:ff9b:1::1]/",
            "http://[2002:7f00:0001::]/",
            "http://[2001::]/",
            "http://[100::1]/",
            "http://[2001:2::1]/",
        ];
        for raw in blocked {
            let url = reqwest::Url::parse(raw).expect("valid url syntax");
            assert!(is_url_allowed(&url).is_err(), "expected blocked: {raw}");
        }
    }

    #[test]
    fn ddg_internal_host_check_is_case_insensitive() {
        assert!(crate::agent::tools::web::search::url_is_ddg_internal(
            "https://Lite.DuckDuckGo.COM/lite/"
        ));
        assert!(!crate::agent::tools::web::search::url_is_ddg_internal(
            "https://notduckduckgo.com/"
        ));
    }
}
