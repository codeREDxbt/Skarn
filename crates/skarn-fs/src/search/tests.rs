#[cfg(test)]
mod cases {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use super::super::builtin::{
        bounded_hit, byte_to_char, find_matches, find_regex_matches, fold_char, read_bounded_line,
        scan_builtin_bounded, search_builtin_with,
    };
    use super::super::engine::{build_regex, rg_source};
    use super::super::json::{lookup, Json};
    use super::super::rg::{
        byte_span_to_char_span, parse_rg_line, rg_on_path, run_rg, run_rg_source, KEY_ENV_VARS,
    };
    use super::super::*;

    /// Line-scan the whole tree under `root` with default bounds (test helper).
    fn scan_builtin(
        root: &Path,
        spans_for_line: impl FnMut(&str) -> Vec<MatchSpan>,
    ) -> Vec<SearchHit> {
        scan_builtin_bounded(
            root,
            spans_for_line,
            &SearchCancel::new(),
            Instant::now() + SEARCH_DEADLINE,
            MAX_SCANNED_BYTES,
        )
        .unwrap_or_default()
    }

    /// `scan_builtin` driven by the literal matcher (test/diagnostic wrapper).
    fn search_builtin(root: &Path, query: &SearchQuery) -> Vec<SearchHit> {
        search_builtin_with(
            root,
            query,
            &SearchCancel::new(),
            Instant::now() + SEARCH_DEADLINE,
        )
        .unwrap_or_default()
    }

    /// Reduce rg's `--json` output stream (one JSON object per line) into
    /// hits. Malformed lines, `begin`/`end`/`summary`/`context` events, and
    /// non-UTF-8 records (rg base64-encodes those in a `bytes` field instead
    /// of `text`) are skipped — they cannot be displayed as text lines.
    fn parse_rg_json(output: &str) -> Vec<SearchHit> {
        output.lines().filter_map(parse_rg_line).collect()
    }

    /// A unique fixture directory under the system temp dir.
    fn temp_root(tag: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = format!(
            "skarn-fs-search-{tag}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create fixture root");
        dir
    }

    fn write(root: &Path, rel: &str, contents: &str) -> PathBuf {
        let path = root.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create fixture parent");
        }
        std::fs::write(&path, contents).expect("write fixture file");
        path
    }

    /// Checked-in `rg --json` output (two files, three matches, a
    /// non-`match` event, and a non-ASCII line whose byte spans differ
    /// from its char spans). Stand-in for a live rg run; the
    /// rg-on-PATH integration test covers the live shape.
    const RG_FIXTURE: &str = concat!(
        r#"{"type":"begin","data":{"path":{"text":"src/editor/buffer.rs"}}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/editor/buffer.rs"},"lines":{"text":"pub fn insert(&mut self, pos: Position, text: &str) {\n"},"line_number":42,"absolute_offset":1123,"submatches":[{"match":{"text":"insert"},"start":7,"end":13}]}}"#,
        "\n",
        r#"{"type":"context","data":{"path":{"text":"src/editor/buffer.rs"},"lines":{"text":"}\n"},"line_number":43,"absolute_offset":1169}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/editor/buffer.rs"},"lines":{"text":"    pub fn line_col(&self, pos: Position) -> (Line, Col) {\n"},"line_number":88,"absolute_offset":2981,"submatches":[{"match":{"text":"pos"},"start":28,"end":31}]}}"#,
        "\n",
        r#"{"type":"end","data":{"path":{"text":"src/editor/buffer.rs"},"binary_offset":null,"stats":{"deadlines":{"total":0,"met":0,"missed":0}}}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/ui/theme.rs"},"lines":{"text":"let s = \"föhn\"; // insert here\n"},"line_number":12,"absolute_offset":55,"submatches":[{"match":{"text":"insert"},"start":20,"end":26}]}}"#,
        "\n",
        r#"{"type":"match","data":{"path":{"text":"src/ui/theme.rs"},"lines":{"text":"pub const INK_CANVAS: Color32 = Color32::from_rgb(0, 0, 0);\n"},"line_number":13,"absolute_offset":91,"submatches":[{"match":{"text":"Color32"},"start":21,"end":28},{"match":{"text":"Color32"},"start":31,"end":38}]}}"#,
        "\n",
        r#"{"type":"summary","data":{"elapsed_total":{"secs":0,"nanos":4,"human":"0s"},"stats":{}}}"#,
        "\n",
    );

    fn spans_of(hit: &SearchHit) -> Vec<(usize, usize)> {
        hit.spans
            .iter()
            .map(|span| (span.start, span.end))
            .collect()
    }

    // -- find_matches (the built-in matcher) ---------------------------------

    #[test]
    fn find_matches_case_insensitive_by_default() {
        // Case-insensitive: "Rope" folds to "rope" and matches.
        let needle: Vec<char> = "rope".chars().map(fold_char).collect();
        assert_eq!(
            spans_of_hit(find_matches("use ropey::Rope;", &needle, false, false)).len(),
            2
        );
        // Case-sensitive: only the exact case matches.
        let needle: Vec<char> = "rope".chars().collect();
        assert_eq!(
            spans_of_hit(find_matches("use ropey::Rope;", &needle, true, false)),
            vec![(4, 8)]
        );
    }

    /// Helper: map spans into (start, end) tuples.
    fn spans_of_hit(spans: Vec<MatchSpan>) -> Vec<(usize, usize)> {
        spans_of(&SearchHit {
            path: PathBuf::new(),
            line_number: 0,
            line_text: String::new(),
            spans,
        })
    }

    #[test]
    fn find_matches_case_sensitive_and_word_modes() {
        let folded: Vec<char> = "insert".chars().map(fold_char).collect();
        let exact: Vec<char> = "insert".chars().collect();

        // Case-sensitive: "Insert" does not match.
        assert!(find_matches("pub fn Insert()", &exact, true, false).is_empty());
        // Case-insensitive: it does.
        assert_eq!(
            spans_of_hit(find_matches("pub fn Insert()", &folded, false, false)),
            vec![(7, 13)]
        );

        // Word mode: "insertion" is not a word match…
        assert!(find_matches("fn insertion()", &folded, false, true).is_empty());
        // …but "insert" bounded by punctuation is.
        assert_eq!(
            spans_of_hit(find_matches("(insert)", &folded, false, true)),
            vec![(1, 7)]
        );
        // Underscore counts as a word character.
        assert!(find_matches("fn insert_x()", &folded, false, true).is_empty());
    }

    #[test]
    fn find_matches_reports_every_occurrence_without_overlap() {
        let needle: Vec<char> = "aa".chars().collect();
        // "aaaa" → two non-overlapping matches.
        assert_eq!(
            spans_of_hit(find_matches("aaaa", &needle, true, false)),
            vec![(0, 2), (2, 4)]
        );
        let needle: Vec<char> = "ab".chars().collect();
        assert_eq!(
            spans_of_hit(find_matches("abab", &needle, true, false)),
            vec![(0, 2), (2, 4)]
        );
    }

    // -- search_builtin (the rg-absent path) ---------------------------------

    #[test]
    fn builtin_finds_lines_with_spans_and_line_numbers() {
        let root = temp_root("basic");
        write(
            &root,
            "src/buffer.rs",
            "fn main() {}\nlet rope = ropey::Rope::new();\nlet other = rope.clone();\n",
        );
        write(&root, "notes.md", "ropey is a rope crate\n");

        let hits = search_builtin(&root, &SearchQuery::new("rope"));
        assert_eq!(hits.len(), 3, "hits: {hits:?}");

        let buffer: Vec<&SearchHit> = hits
            .iter()
            .filter(|hit| hit.path.ends_with("src/buffer.rs"))
            .collect();
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer[0].line_number, 2);
        assert_eq!(buffer[0].line_text, "let rope = ropey::Rope::new();");
        // Case-insensitive: "rope", the "rope" inside "ropey", and "Rope".
        assert_eq!(spans_of(buffer[0]), vec![(4, 8), (11, 15), (18, 22)]);
        assert_eq!(buffer[1].line_number, 3);
        assert_eq!(spans_of(buffer[1]), vec![(12, 16)]);

        let notes = hits
            .iter()
            .find(|hit| hit.path.ends_with("notes.md"))
            .unwrap();
        assert_eq!(notes.line_number, 1);
        // "rope" inside "ropey" and the standalone "rope".
        assert_eq!(spans_of(notes), vec![(0, 4), (11, 15)]);
    }

    #[test]
    fn builtin_respects_case_and_word_toggles() {
        let root = temp_root("toggles");
        write(&root, "a.txt", "Rope rope roperope\nrope_rope\n");

        // Case-insensitive, substring (default): lines 1 and 2.
        assert_eq!(search_builtin(&root, &SearchQuery::new("rope")).len(), 2);

        // Case-sensitive: only the lowercase hits — "Rope" at column 0 is
        // not reported, but the line's other hits are.
        let case = search_builtin(&root, &SearchQuery::new("rope").case_sensitive(true));
        assert_eq!(case.len(), 2);
        assert_eq!(spans_of(&case[0]), vec![(5, 9), (10, 14), (14, 18)]);

        // Word mode: "roperope" and "rope_rope" are not word matches; the
        // two standalone words on line 1 are ("Rope" is case-folded).
        let word = search_builtin(&root, &SearchQuery::new("rope").whole_word(true));
        assert_eq!(word.len(), 1);
        assert_eq!(spans_of(&word[0]), vec![(0, 4), (5, 9)]);
    }

    #[test]
    fn builtin_respects_gitignore_and_hidden_entries() {
        let root = temp_root("gitignore");
        write(&root, ".gitignore", "ignored.txt\nhidden_dir/\n");
        write(&root, "kept.txt", "ropey here\n");
        write(&root, "ignored.txt", "ropey ignored\n");
        write(&root, "hidden_dir/inner.txt", "ropey hidden\n");
        write(&root, ".hidden.txt", "ropey dotfile\n");

        let hits = search_builtin(&root, &SearchQuery::new("ropey"));
        assert_eq!(hits.len(), 1, "hits: {hits:?}");
        assert!(hits[0].path.ends_with("kept.txt"));
    }

    #[test]
    fn builtin_skips_binary_and_streams_oversize_files() {
        let root = temp_root("binary");
        write(&root, "binary.bin", "ropey\x00ropey");
        let hits = search_builtin(&root, &SearchQuery::new("ropey"));
        assert!(hits.is_empty(), "NUL-containing file must be skipped");

        // Before P1 the builtin silently dropped every file over 1 MiB. The
        // scanner now streams: a 2 MiB text file must be searched to its end.
        let mut big = String::with_capacity(2 * 1024 * 1024 + 16);
        while big.len() < 2 * 1024 * 1024 {
            big.push_str("filler line without the needle\n");
        }
        big.push_str("ropey at the end\n");
        write(&root, "big.txt", &big);
        let hits = search_builtin(&root, &SearchQuery::new("ropey"));
        assert_eq!(hits.len(), 1, "huge file must not silently disappear");
        assert!(hits[0].path.ends_with("big.txt"));
        assert_eq!(hits[0].line_number, 1 + big.matches('\n').count() - 1);
    }

    #[test]
    fn bounded_line_reader_skips_one_overlong_line_and_keeps_the_rest() {
        let root = temp_root("long-line");
        let long = "x".repeat(64);
        write(
            &root,
            "long.txt",
            &format!("{long}\nneedle\n{long}needle\n"),
        );
        // A 32-byte cap skips the two overlong lines but keeps the short match.
        let mut reader = std::io::BufReader::new(
            std::fs::File::open(root.join("long.txt")).expect("open fixture"),
        );
        let mut buf = Vec::new();
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 32).unwrap(),
            Some((true, 65)),
            "the 64-byte line overflows and reports consumed byte count"
        );
        assert!(buf.is_empty());
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 32).unwrap(),
            Some((false, 7))
        );
        assert_eq!(buf, b"needle\n");
        assert_eq!(
            read_bounded_line(&mut reader, &mut buf, 32).unwrap(),
            Some((true, 71)),
            "the last overlong line is consumed"
        );
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 32).unwrap(), None);
    }

    #[test]
    fn json_parser_enforces_depth_u64_bounds_and_unpaired_surrogates() {
        use super::super::json::Json;
        let deep = "[".repeat(40) + &"]".repeat(40);
        assert!(Json::parse(&deep).is_err(), "deeply nested JSON must fail");

        assert_eq!(Json::parse("1e30").unwrap().as_u64(), None);
        assert_eq!(Json::parse("42").unwrap().as_u64(), Some(42));

        assert_eq!(
            Json::parse(r#""\uD83D\u0041""#).unwrap().as_str(),
            Some("\u{FFFD}A"),
            "unpaired high surrogate must not swallow following \\u0041"
        );
    }

    #[test]
    fn builtin_crlf_lines_and_unicode_columns() {
        let root = temp_root("crlf");
        write(&root, "win.txt", "f\u{f6}hn ropey\r\nplain ropey\r\n");

        let hits = search_builtin(&root, &SearchQuery::new("ropey"));
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].line_text, "f\u{f6}hn ropey");
        assert_eq!(spans_of(&hits[0]), vec![(5, 10)], "char columns, not bytes");
        assert_eq!(hits[1].line_number, 2);
    }

    // -- search_in_files (engine selection) ----------------------------------

    #[test]
    fn empty_pattern_returns_no_hits_on_both_engines() {
        let root = temp_root("empty");
        write(&root, "a.txt", "anything");
        assert!(search_in_files(&root, &SearchQuery::new(""))
            .unwrap()
            .is_empty());
        assert!(search_builtin(&root, &SearchQuery::new("")).is_empty());
    }

    #[test]
    fn search_ids_are_unique() {
        let a = SearchId::next();
        let b = SearchId::next();
        assert_ne!(a, b);
        assert!(b.as_u64() > a.as_u64());
    }

    // -- parse_rg_json (checked-in fixture output) ---------------------------

    #[test]
    fn parse_rg_fixture_reduces_to_hits_with_char_spans() {
        let hits = parse_rg_json(RG_FIXTURE);
        assert_eq!(hits.len(), 4, "hits: {hits:?}");

        let buffer: Vec<&SearchHit> = hits
            .iter()
            .filter(|hit| hit.path == *Path::new("src/editor/buffer.rs"))
            .collect();
        assert_eq!(buffer.len(), 2);
        assert_eq!(buffer[0].line_number, 42);
        assert_eq!(
            buffer[0].line_text,
            "pub fn insert(&mut self, pos: Position, text: &str) {"
        );
        assert_eq!(spans_of(buffer[0]), vec![(7, 13)]);
        assert_eq!(buffer[1].line_number, 88);
        assert_eq!(spans_of(buffer[1]), vec![(28, 31)]);

        let theme: Vec<&SearchHit> = hits
            .iter()
            .filter(|hit| hit.path == *Path::new("src/ui/theme.rs"))
            .collect();
        assert_eq!(theme.len(), 2);
        // Trailing newline trimmed from the display text.
        assert_eq!(theme[0].line_text, "let s = \"f\u{f6}hn\"; // insert here");
        // byte span (20, 26) over "föhn…" is char span (19, 25).
        assert_eq!(spans_of(theme[0]), vec![(19, 25)]);
        assert_eq!(spans_of(theme[1]), vec![(21, 28), (31, 38)]);
    }

    #[test]
    fn parse_rg_json_skips_junk_and_bytes_encoded_records() {
        let output = concat!(
            "not json\n",
            "\n",
            r#"{"type":"match","data":{"path":{"bytes":"aGk="},"lines":{"text":"hi\n"},"line_number":1,"submatches":[{"match":{"text":"hi"},"start":0,"end":2}]}}"#,
            "\n",
            r#"{"type":"match","data":{"path":{"text":"ok.rs"},"lines":{"bytes":"aGk="},"line_number":1,"submatches":[{"match":{"text":"hi"},"start":0,"end":2}]}}"#,
            "\n",
        );
        assert!(parse_rg_json(output).is_empty());
    }

    #[test]
    fn byte_span_conversion_rejects_mid_char_and_reversed_spans() {
        let line = "f\u{f6}hn"; // ö is 2 bytes: char 1 spans bytes 1-2
        assert_eq!(byte_to_char(line, 0), Some(0));
        assert_eq!(byte_to_char(line, 1), Some(1), "start of ö");
        assert_eq!(byte_to_char(line, 2), None, "mid-char offset");
        assert_eq!(byte_to_char(line, 3), Some(2));
        assert_eq!(byte_to_char(line, 5), Some(4), "end of line");
        assert!(byte_to_char(line, 9).is_none(), "out of bounds");
        assert_eq!(
            byte_span_to_char_span(line, 0, 5),
            Some(MatchSpan { start: 0, end: 4 })
        );
        assert!(byte_span_to_char_span(line, 3, 1).is_none(), "reversed");
        assert!(
            byte_span_to_char_span(line, 2, 4).is_none(),
            "mid-char start"
        );
    }

    // -- the JSON parser itself -----------------------------------------------

    #[test]
    fn json_parser_handles_the_full_grammar() {
        let value = Json::parse(r#"{"a":[1,-2.5e2,true,false,null,"x\"yDé"],"b":"\\/\b\f\n\r\t"}"#)
            .expect("parse");
        let fields = value.as_object().expect("object");
        let array = lookup(fields, "a").and_then(Json::as_array).expect("array");
        assert_eq!(array[0], Json::Number(1.0));
        assert_eq!(array[1], Json::Number(-250.0));
        assert_eq!(array[2], Json::Bool(true));
        assert_eq!(array[3], Json::Bool(false));
        assert_eq!(array[4], Json::Null);
        assert_eq!(
            lookup(fields, "a").unwrap().as_array().unwrap()[5],
            Json::String("x\"yD\u{e9}".to_owned())
        );
        assert_eq!(
            lookup(fields, "b").and_then(Json::as_str),
            Some("\\/\u{8}\u{c}\n\r\t")
        );

        assert!(Json::parse("{\"a\":1} extra").is_err());
        assert!(Json::parse("[1,]").is_err());
        assert!(Json::parse("{\"a\" 1}").is_err());
        assert!(Json::parse("\"unterminated").is_err());
    }

    #[test]
    fn json_parser_pairs_surrogates_and_replaces_lonely_ones() {
        // U+1F600 = 😀 = surrogates D83D DE00.
        let value = Json::parse(r#""😀""#).expect("parse");
        assert_eq!(value.as_str(), Some("\u{1F600}"));
        // A lone high surrogate becomes U+FFFD, not a panic.
        let value = Json::parse(r#""\ud83d""#).expect("parse");
        assert_eq!(value.as_str(), Some("\u{FFFD}"));
    }

    // -- rg integration (only when rg is actually on PATH) --------------------

    #[test]
    fn rg_path_matches_the_builtin_scanner_when_rg_is_available() {
        if !rg_on_path() {
            // rg is an optional PATH binary (ARCHITECTURE.md §10.2); on
            // machines without it the fallback above is the engine under
            // test and the checked-in fixture covers the parsing path.
            eprintln!("skipping: no `rg` on PATH");
            return;
        }
        let root = temp_root("rg");
        write(
            &root,
            "src/buffer.rs",
            "fn main() {}\nlet rope = ropey::Rope::new();\nlet other = rope.clone();\n",
        );
        write(&root, "notes.md", "ropey is a rope crate\n");
        write(&root, "ignored.txt", "ropey ignored\n");
        write(&root, ".gitignore", "ignored.txt\n");

        let query = SearchQuery::new("rope");
        let via_rg = run_rg(
            &root,
            &rg_source(&query, true),
            &SearchCancel::new(),
            Instant::now() + SEARCH_DEADLINE,
        )
        .expect("rg run");
        let via_builtin = search_builtin(&root, &query);

        let key = |hit: &SearchHit| {
            (
                hit.path.clone(),
                hit.line_number,
                hit.line_text.clone(),
                spans_of(hit),
            )
        };
        let mut rg_sorted: Vec<_> = via_rg.iter().map(key).collect();
        let mut builtin_sorted: Vec<_> = via_builtin.iter().map(key).collect();
        rg_sorted.sort();
        builtin_sorted.sort();
        assert_eq!(rg_sorted, builtin_sorted);
    }

    // -- search_in_files end-to-end (whichever engine is live) ----------------

    #[test]
    fn search_in_files_finds_workspace_hits() {
        let root = temp_root("e2e");
        write(&root, "lib.rs", "mod rope_holder;\n");
        let hits = search_in_files(&root, &SearchQuery::new("rope_holder")).expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line_number, 1);
        assert_eq!(spans_of(&hits[0]), vec![(4, 15)]);
    }

    // -- the regex engine -----------------------------------------------------

    #[test]
    fn regex_search_matches_with_char_columns() {
        let root = temp_root("regex-match");
        write(&root, "src/lib.rs", "let value = 41;\nh\u{e9}llo 42\n");
        let hits = search_in_files_regex(&root, &SearchQuery::new(r"\d+")).expect("regex search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].line_number, 1);
        assert_eq!(spans_of(&hits[0]), vec![(12, 14)]);
        assert_eq!(hits[1].line_number, 2);
        assert_eq!(
            spans_of(&hits[1]),
            vec![(6, 8)],
            "columns are chars, not bytes"
        );
    }

    #[test]
    fn regex_search_honours_the_case_toggle() {
        let root = temp_root("regex-case");
        write(&root, "mixed.txt", "Hello\nhello\nHELLO\n");

        let insensitive =
            search_in_files_regex(&root, &SearchQuery::new("hello")).expect("case-insensitive");
        assert_eq!(insensitive.len(), 3);
        assert!(insensitive.iter().all(|hit| spans_of(hit) == vec![(0, 5)]));

        let sensitive =
            search_in_files_regex(&root, &SearchQuery::new("hello").case_sensitive(true))
                .expect("case-sensitive");
        assert_eq!(sensitive.len(), 1);
        assert_eq!(sensitive[0].line_number, 2);
    }

    #[test]
    fn regex_whole_word_requires_boundaries() {
        let root = temp_root("regex-word");
        write(&root, "words.txt", "needle needleless\n");

        let substring =
            search_in_files_regex(&root, &SearchQuery::new("needle")).expect("substring");
        assert_eq!(spans_of(&substring[0]), vec![(0, 6), (7, 13)]);

        let word = search_in_files_regex(&root, &SearchQuery::new("needle").whole_word(true))
            .expect("whole word");
        assert_eq!(spans_of(&word[0]), vec![(0, 6)]);
    }

    #[test]
    fn regex_whole_word_matches_non_word_edges_like_the_literal_engine() {
        let root = temp_root("regex-word-edges");
        write(
            &root,
            "symbols.txt",
            "C++ and xC++\n@foo and x@foo\na->b and xa->b\n",
        );

        for (literal_pattern, regex_pattern) in [("C++", r"C\+\+"), ("@foo", "@foo"), ("->", "->")]
        {
            let literal =
                search_builtin(&root, &SearchQuery::new(literal_pattern).whole_word(true));
            let regex =
                search_in_files_regex(&root, &SearchQuery::new(regex_pattern).whole_word(true))
                    .expect("regex whole word");
            assert_eq!(
                spans_of(&literal[0]),
                spans_of(&regex[0]),
                "{literal_pattern}"
            );
        }

        // A word-edge pattern still respects both boundaries.
        let literal = search_builtin(&root, &SearchQuery::new("foo").whole_word(true));
        assert_eq!(spans_of(&literal[0]), vec![(1, 4), (11, 14)]);
    }

    #[test]
    fn rg_literal_parity_covers_symbols_case_and_whole_word() {
        if !rg_on_path() {
            eprintln!("skipping: no `rg` on PATH");
            return;
        }
        let root = temp_root("rg-literal-parity");
        write(
            &root,
            "symbols.txt",
            "@foo and x@foo\nC++ and xC++\na->b and xa->b\nHello HELLO hello\nneedle needleless\n",
        );
        for query in [
            SearchQuery::new("@foo"),
            SearchQuery::new("C++"),
            SearchQuery::new("->"),
            SearchQuery::new("hello"),
            SearchQuery::new("hello").case_sensitive(true),
            SearchQuery::new("needle").whole_word(true),
            SearchQuery::new("@foo").whole_word(true),
            SearchQuery::new("C++").whole_word(true),
            SearchQuery::new("->").whole_word(true),
        ] {
            let via_rg = run_rg(
                &root,
                &rg_source(&query, true),
                &SearchCancel::new(),
                Instant::now() + SEARCH_DEADLINE,
            )
            .expect("rg run");
            let via_builtin = search_builtin(&root, &query);
            assert_eq!(sorted_keys(&via_rg), sorted_keys(&via_builtin), "{query:?}");
        }
    }

    #[test]
    fn rg_regex_parity_covers_symbols_case_whole_word_and_invalid_patterns() {
        if !rg_on_path() {
            eprintln!("skipping: no `rg` on PATH");
            return;
        }
        let root = temp_root("rg-regex-parity");
        write(
            &root,
            "symbols.txt",
            "@foo and x@foo\nC++ and xC++\na->b and xa->b\nHello HELLO hello\nlet value = 41;\n",
        );
        for query in [
            SearchQuery::new(r"@foo"),
            SearchQuery::new(r"C\+\+"),
            SearchQuery::new("->"),
            SearchQuery::new("hello"),
            SearchQuery::new("hello").case_sensitive(true),
            SearchQuery::new(r"\d+"),
            SearchQuery::new("needle").whole_word(true),
            SearchQuery::new(r"@foo").whole_word(true),
            SearchQuery::new(r"C\+\+").whole_word(true),
        ] {
            let source = rg_source(&query, false);
            let via_rg = run_rg_source(
                &root,
                &source,
                &SearchCancel::new(),
                Instant::now() + SEARCH_DEADLINE,
            )
            .expect("rg regex run");
            let regex = build_regex(&query).expect("valid regex");
            let via_builtin = scan_builtin(&root, |line| find_regex_matches(line, &regex));
            assert_eq!(sorted_keys(&via_rg), sorted_keys(&via_builtin), "{query:?}");
        }

        // The local validation is what makes invalid regex typed on both
        // engines; `rg` is never spawned for it.
        let invalid = search_in_files_regex(&root, &SearchQuery::new("(unclosed"));
        assert!(matches!(invalid, Err(SearchError::InvalidPattern(_))));
    }

    /// Stable comparison key for hit lists from the two engines.
    type HitKey = (PathBuf, usize, String, Vec<(usize, usize)>);

    fn sorted_keys(hits: &[SearchHit]) -> Vec<HitKey> {
        let mut keys: Vec<_> = hits
            .iter()
            .map(|hit| {
                (
                    hit.path.clone(),
                    hit.line_number,
                    hit.line_text.clone(),
                    spans_of(hit),
                )
            })
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn regex_invalid_pattern_is_a_typed_error() {
        let root = temp_root("regex-invalid");
        write(&root, "file.txt", "content\n");
        let err = search_in_files_regex(&root, &SearchQuery::new("(unclosed")).unwrap_err();
        assert!(matches!(err, SearchError::InvalidPattern(_)));
        assert!(err.to_string().contains("invalid regular expression"));
    }

    #[test]
    fn regex_multi_hit_line_reports_every_span() {
        let root = temp_root("regex-multi");
        write(&root, "code.rs", "let a = 1; let b = 2; let c = 3;\n");
        let hits = search_in_files_regex(&root, &SearchQuery::new(r"\d")).expect("regex search");
        assert_eq!(hits.len(), 1, "one hit per matching line");
        assert_eq!(spans_of(&hits[0]), vec![(8, 9), (19, 20), (30, 31)]);
    }

    #[test]
    fn search_error_display_is_informative() {
        let err = SearchError::Rg("exit 2: permission denied".into());
        assert!(err.to_string().contains("ripgrep failed"));
        let err: SearchError = std::io::Error::other("boom").into();
        assert!(err.to_string().contains("io error"));
        let err = SearchError::InvalidPattern("unclosed group".into());
        assert!(err.to_string().contains("invalid regular expression"));
        assert_eq!(SearchError::Cancelled.to_string(), "search cancelled");
    }

    // -- responsiveness: cancellation, deadlines and memory caps --------------

    #[test]
    fn cancelled_search_returns_the_cancelled_error_before_touching_disk() {
        let root = temp_root("cancel-pre");
        write(&root, "a.txt", "needle\n");
        let cancel = SearchCancel::new();
        cancel.cancel();
        let literal = search_in_files_cancellable(&root, &SearchQuery::new("needle"), &cancel);
        assert!(matches!(literal, Err(SearchError::Cancelled)));
        let regex = search_in_files_regex_cancellable(&root, &SearchQuery::new("needle"), &cancel);
        assert!(matches!(regex, Err(SearchError::Cancelled)));
    }

    #[test]
    fn cancellation_stops_the_builtin_scanner_mid_file() {
        let root = temp_root("cancel-mid");
        write(&root, "a.txt", "needle\nneedle\nneedle\n");
        let cancel = SearchCancel::new();
        let canceller = cancel.clone();
        let result = scan_builtin_bounded(
            &root,
            |line| {
                // Cancel after the first matching line is reported.
                if line.contains("needle") {
                    canceller.cancel();
                }
                find_matches(line, &['n', 'e', 'e', 'd', 'l', 'e'], true, false)
            },
            &cancel,
            Instant::now() + SEARCH_DEADLINE,
            MAX_SCANNED_BYTES,
        );
        assert!(matches!(result, Err(SearchError::Cancelled)));
    }

    #[test]
    fn search_guard_cancels_its_token_on_drop() {
        let cancel = SearchCancel::new();
        {
            let _guard = cancel.guard();
            assert!(!cancel.is_cancelled());
        }
        assert!(cancel.is_cancelled());
    }

    #[test]
    fn a_new_interactive_search_supersedes_the_previous_one() {
        let root = temp_root("interactive");
        let first = start_interactive_search(&root);
        assert!(!first.is_cancelled());
        let second = start_interactive_search(&root);
        assert!(
            first.is_cancelled(),
            "the previous search must be cancelled"
        );
        assert!(!second.is_cancelled());
        drop(second);
        // A later search must not see a stale slot.
        let third = start_interactive_search(&root);
        assert!(!third.is_cancelled());
    }

    #[test]
    fn cancelling_without_starting_stops_the_running_search_and_clears_its_slot() {
        let root = temp_root("cancel-before-lock");
        let running = start_interactive_search(&root);
        assert!(!running.is_cancelled());
        assert!(cancel_interactive_search(&root));
        assert!(
            running.is_cancelled(),
            "the running search must observe the cancel signal"
        );
        // The slot is gone, so a retry does not cancel a phantom search.
        assert!(!cancel_interactive_search(&root));
        // Dropping the superseded guard must not remove the next search's slot.
        drop(running);
        let next = start_interactive_search(&root);
        assert!(!next.is_cancelled());
    }

    #[test]
    fn over_long_hit_lines_are_truncated_and_their_spans_clipped() {
        let root = temp_root("minified");
        // One 20k-char line with the needle at the start and at the end.
        let mut line = String::from("needle");
        line.push_str(&"x".repeat(20_000));
        line.push_str("needle");
        write(&root, "bundle.min.js", &format!("{line}\n"));

        let hits = search_builtin(&root, &SearchQuery::new("needle"));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].line_text.chars().count(), MAX_HIT_LINE_CHARS);
        assert_eq!(
            spans_of(&hits[0]),
            vec![(0, 6)],
            "spans past the preview cap are dropped"
        );
    }

    #[test]
    fn hit_budget_stops_the_builtin_scan_early() {
        let root = temp_root("budget");
        for index in 0..50 {
            write(&root, &format!("f{index:02}.txt"), "needle\n");
        }
        // 7 bytes covers the first file exactly; the next file is not read.
        let hits = scan_builtin_bounded(
            &root,
            |line| find_matches(line, &['n', 'e', 'e', 'd', 'l', 'e'], true, false),
            &SearchCancel::new(),
            Instant::now() + SEARCH_DEADLINE,
            7,
        )
        .expect("scan");
        assert_eq!(hits.len(), 1, "the byte budget bounds the scan");
    }

    #[test]
    fn expired_deadline_stops_the_builtin_scan() {
        let root = temp_root("deadline");
        for index in 0..20 {
            write(&root, &format!("f{index:02}.txt"), "needle\n");
        }
        let hits = scan_builtin_bounded(
            &root,
            |line| find_matches(line, &['n', 'e', 'e', 'd', 'l', 'e'], true, false),
            &SearchCancel::new(),
            Instant::now(),
            1024 * 1024,
        )
        .expect("scan");
        assert!(
            hits.len() < 20,
            "an expired deadline returns partial results, got {}",
            hits.len()
        );
    }

    #[test]
    fn bounded_hit_keeps_short_lines_untouched() {
        let hit = SearchHit {
            path: PathBuf::from("a.rs"),
            line_number: 1,
            line_text: "let x = 1;".to_owned(),
            spans: vec![MatchSpan { start: 4, end: 5 }],
        };
        assert_eq!(bounded_hit(hit.clone()), hit);
    }

    #[test]
    fn rg_key_env_vars_strip_both_skarn_and_legacy_keys() {
        // skarn-v1-migration-compat
        assert!(KEY_ENV_VARS.contains(&"SKARN_API_KEY"));
        assert!(KEY_ENV_VARS.contains(&"SELORA_API_KEY")); // skarn-v1-migration-compat
        assert!(KEY_ENV_VARS.contains(&"OPENAI_API_KEY"));
    }
}
