#[cfg(test)]
mod cases {
    use gpui::rgb;

    use crate::runtime_bridge::TerminalSessionBuffer;
    use crate::theme::ThemeVariant;

    use super::super::{
        build_terminal_row_runs, compute_terminal_grid, resolve_vt100_color, TERM_CELL_HEIGHT_PX,
        TERM_CELL_WIDTH_PX,
    };

    #[test]
    fn terminal_grid_calculation_clamps_safely() {
        let (cols, rows) =
            compute_terminal_grid(800.0, 240.0, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
        assert!((95..=105).contains(&cols));
        assert!((12..=14).contains(&rows));

        let (min_c, min_r) =
            compute_terminal_grid(0.0, 0.0, TERM_CELL_WIDTH_PX, TERM_CELL_HEIGHT_PX);
        assert_eq!((min_c, min_r), (2, 1));
    }

    #[test]
    fn ansi_colors_map_cleanly_across_all_three_mineral_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            let palette = t.ansi_palette();
            assert_eq!(
                resolve_vt100_color(vt100::Color::Default, t.ink_primary, &palette),
                t.ink_primary
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Idx(1), t.ink_primary, &palette),
                palette[1]
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Idx(10), t.ink_primary, &palette),
                palette[10]
            );
            assert_eq!(
                resolve_vt100_color(vt100::Color::Rgb(0x12, 0x34, 0x56), t.ink_primary, &palette),
                rgb(0x123456)
            );
        }
    }

    #[test]
    fn vt100_screen_renders_styled_runs_and_cursor_overlay() {
        let t = ThemeVariant::BasaltDark.palette();
        let palette = t.ansi_palette();
        let mut term = TerminalSessionBuffer::new("t1".into(), "pwsh".into(), ".".into(), 20, 4);
        term.push_output("\x1b]0;build-shell\x07\x1b[32mOK\x1b[0m hi");
        assert_eq!(term.title, "build-shell");

        let runs = build_terminal_row_runs(term.parser.screen(), 0, 20, Some(0), t, &palette);
        assert_eq!(runs[0].text, "O");
        assert_eq!(runs[0].bg, Some(t.pyrite));
        assert_eq!(runs[1].text, "K");
        assert_eq!(runs[1].fg, palette[2]);
        assert!(runs.iter().any(|r| r.text.contains(" hi")));

        term.resize(40, 10);
        assert_eq!((term.cols, term.rows), (40, 10));
    }

    #[test]
    fn osc_title_handles_bel_and_st_terminators() {
        assert_eq!(
            crate::runtime_bridge::extract_osc_title("\x1b]0;Skarn\x07hello"),
            Some("Skarn".to_string())
        );
        assert_eq!(
            crate::runtime_bridge::extract_osc_title("\x1b]2;pwsh 7\x1b\\prompt>"),
            Some("pwsh 7".to_string())
        );
        assert_eq!(crate::runtime_bridge::extract_osc_title("plain text"), None);
    }

    #[test]
    fn terminal_buffer_answers_split_dsr_and_da_queries() {
        let mut term = TerminalSessionBuffer::new("t1".into(), "pwsh".into(), ".".into(), 80, 24);
        assert!(term.push_output("boot\x1b[").is_empty());
        let replies = term.push_output("6n");
        assert_eq!(replies, vec!["\x1b[1;5R".to_string()]);
        assert_eq!(term.push_output("\x1b[?6n"), vec!["\x1b[?1;5R".to_string()]);
        assert_eq!(term.push_output("\x1b[5n"), vec!["\x1b[0n".to_string()]);
        assert_eq!(term.push_output("\x1b[c"), vec!["\x1b[?1;2c".to_string()]);
    }
}
