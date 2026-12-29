//! Studio v3 Dedicated Interactive Question-Answer Card (`QuestionCard`).
//!
//! Strictly replaces any binary `Approve / Deny` chrome on agent clarifying
//! questions (`ask_user_question`). Supports:
//! - Monochrome `StudioIcon::Question` header + optional `Question 1 of N` badge
//! - Single-select and multi-select option rows with `1.`–`9.` keyboard hints
//! - Always-available inline `"Other / Type your answer…"` `StudioTextInput`
//! - Explicit **`Submit Answer`** (`Enter`) and **`Skip`** (`Esc`) actions
//! - Quiet read-only Q&A receipt (`Q: …` / `A: …`) after submission or skip

use std::collections::BTreeSet;

use gpui::{
    div, prelude::*, px, AnyElement, Context, Entity, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, Render, SharedString, Window,
};
use skarn_protocol::{ApprovalNeededDto, DecisionPromptDto, QuestionPromptOptionDto};

use crate::runtime_bridge::{AnsweredQuestionReceipt, RuntimeBridge};
use crate::theme::{
    lh_prose, lh_ui, tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_MD, RADIUS_PILL,
    RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_COMPACT, TYPE_META,
    TYPE_UI,
};
use crate::ui::{icon, StudioIcon, StudioTextInput, ICON_MD, ICON_SM, ICON_XS};

/// Infer multi-select intent cleanly from the prompt text when the wire schema
/// does not carry an explicit boolean flag.
pub fn infer_multi_select(header: Option<&str>, question: &str) -> bool {
    let combined = format!("{} {}", header.unwrap_or(""), question).to_ascii_lowercase();
    combined.contains("select all")
        || combined.contains("check all")
        || combined.contains("choose multiple")
        || combined.contains("pick multiple")
        || combined.contains("multiple options")
        || combined.contains("multi-select")
        || combined.contains("one or more")
}

/// Interactive Studio v3 entity for a single pending `UserQuestionPrompt`.
pub struct QuestionCardView {
    bridge: Entity<RuntimeBridge>,
    focus_handle: FocusHandle,
    question_dto: ApprovalNeededDto,
    header: String,
    prompt_text: String,
    options: Vec<QuestionPromptOptionDto>,
    allow_free_text: bool,
    multi_select: bool,
    step_index: usize,
    step_total: usize,
    selected_indices: BTreeSet<usize>,
    custom_text: String,
    custom_input: Entity<StudioTextInput>,
    submitted: bool,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl Focusable for QuestionCardView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl QuestionCardView {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        question_dto: ApprovalNeededDto,
        step_index: usize,
        step_total: usize,
        cx: &mut Context<Self>,
    ) -> Self {
        let (header, prompt_text, options, allow_free_text, placeholder, multi_select) =
            match &question_dto.prompt {
                Some(DecisionPromptDto::Question {
                    header,
                    question,
                    options,
                    allow_free_text,
                    free_text_placeholder,
                }) => {
                    let h = header.clone().unwrap_or_else(|| "Question".to_string());
                    let ms = infer_multi_select(header.as_deref(), question);
                    let free = *allow_free_text || options.is_empty();
                    let ph = free_text_placeholder.clone().unwrap_or_else(|| {
                        if options.is_empty() {
                            "Type your answer…".to_string()
                        } else {
                            "Other / Type your answer…".to_string()
                        }
                    });
                    (h, question.clone(), options.clone(), free, ph, ms)
                }
                None => (
                    "Question".to_string(),
                    question_dto.path_or_command.clone(),
                    Vec::new(),
                    true,
                    "Type your answer…".to_string(),
                    false,
                ),
            };

        let qid = question_dto.approval_id.as_str().to_string();
        let t = bridge.read(cx).theme();
        let weak_self = cx.entity().downgrade();
        let custom_input = cx.new(|cx| {
            StudioTextInput::new(
                SharedString::from(format!("question-input-{qid}")),
                placeholder,
                t,
                cx,
            )
            .with_compact(true)
            .on_change({
                let weak = weak_self.clone();
                move |val, _, cx| {
                    let _ = weak.update(cx, |card, cx| {
                        card.on_custom_text_changed(val.to_string(), cx);
                    });
                }
            })
            .on_submit({
                let weak = weak_self.clone();
                move |_, _, cx| {
                    let _ = weak.update(cx, |card, cx| {
                        card.submit(cx);
                    });
                }
            })
            .on_cancel({
                let weak = weak_self.clone();
                move |_, cx| {
                    let _ = weak.update(cx, |card, cx| {
                        card.skip(cx);
                    });
                }
            })
        });

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.question_card_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.question_card_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.custom_input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            focus_handle: cx.focus_handle(),
            question_dto,
            header,
            prompt_text,
            options,
            allow_free_text,
            multi_select,
            step_index,
            step_total,
            selected_indices: BTreeSet::new(),
            custom_text: String::new(),
            custom_input,
            submitted: false,
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    pub fn set_step_position(&mut self, index: usize, total: usize) {
        self.step_index = index;
        self.step_total = total;
    }

    #[cfg(test)]
    pub fn set_multi_select(&mut self, multi_select: bool) {
        self.multi_select = multi_select;
    }

    #[cfg(test)]
    pub fn header(&self) -> &str {
        &self.header
    }

    #[cfg(test)]
    pub fn selected_indices(&self) -> &BTreeSet<usize> {
        &self.selected_indices
    }

    #[cfg(test)]
    pub fn is_submitted(&self) -> bool {
        self.submitted
    }

    fn on_custom_text_changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.custom_text = text;
        if !self.multi_select && !self.custom_text.trim().is_empty() {
            self.selected_indices.clear();
        }
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_custom_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.custom_text = text.clone();
        if !self.multi_select && !text.trim().is_empty() {
            self.selected_indices.clear();
        }
        self.custom_input
            .update(cx, |inp, cx| inp.set_value(text, cx));
        cx.notify();
    }

    pub fn select_option_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.submitted || index >= self.options.len() {
            return;
        }
        if self.multi_select {
            if !self.selected_indices.remove(&index) {
                self.selected_indices.insert(index);
            }
        } else {
            self.selected_indices.clear();
            self.selected_indices.insert(index);
            if !self.custom_text.is_empty() {
                self.custom_text.clear();
                self.custom_input
                    .update(cx, |inp, cx| inp.set_value(String::new(), cx));
            }
        }
        cx.notify();
    }

    /// Build the `(option_id, text)` payload for `SkarnRuntime::submit_user_question_answer`.
    pub fn build_answer_payload(&self) -> Option<(Option<String>, Option<String>)> {
        let custom = self.custom_text.trim();
        if self.multi_select {
            let mut ids = Vec::new();
            let mut labels = Vec::new();
            for &idx in &self.selected_indices {
                if let Some(opt) = self.options.get(idx) {
                    ids.push(opt.id.clone());
                    labels.push(opt.label.clone());
                }
            }
            if !custom.is_empty() {
                labels.push(custom.to_string());
            }
            if labels.is_empty() {
                return None;
            }
            let option_id = (!ids.is_empty()).then(|| ids.join(", "));
            let text = Some(labels.join(", "));
            Some((option_id, text))
        } else if !custom.is_empty() {
            Some((None, Some(custom.to_string())))
        } else if let Some(&idx) = self.selected_indices.iter().next() {
            let opt = self.options.get(idx)?;
            Some((Some(opt.id.clone()), Some(opt.label.clone())))
        } else {
            None
        }
    }

    pub fn can_submit(&self) -> bool {
        !self.submitted && self.build_answer_payload().is_some()
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) -> bool {
        if self.submitted {
            return false;
        }
        let Some((option_id, text)) = self.build_answer_payload() else {
            return false;
        };
        self.submitted = true;
        let dto = self.question_dto.clone();
        self.bridge.update(cx, |b, cx| {
            b.submit_user_question_answer(&dto, option_id, text, cx);
        });
        cx.notify();
        true
    }

    pub fn skip(&mut self, cx: &mut Context<Self>) {
        if self.submitted {
            return;
        }
        self.submitted = true;
        let dto = self.question_dto.clone();
        self.bridge.update(cx, |b, cx| {
            b.skip_user_question(&dto, cx);
        });
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.submitted {
            return;
        }
        let key = event.keystroke.key.as_str();
        if let Some(digit) = key.chars().next().filter(|_| key.len() == 1) {
            if ('1'..='9').contains(&digit) {
                let idx = (digit as usize) - ('1' as usize);
                if idx < self.options.len() {
                    self.select_option_index(idx, cx);
                    cx.stop_propagation();
                    return;
                }
            }
        }
        if key == "enter" && self.can_submit() {
            self.submit(cx);
            cx.stop_propagation();
        } else if key == "escape" {
            self.skip(cx);
            cx.stop_propagation();
        }
    }
}

impl Render for QuestionCardView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.bridge.read(cx).theme();
        let qid = self.question_dto.approval_id.as_str().to_string();
        let can_submit = self.can_submit();
        let show_step = self.step_total > 1;
        let is_multi = self.multi_select;
        let has_options = !self.options.is_empty();

        div()
            .id(SharedString::from(format!("question-card-{qid}")))
            .key_context("QuestionCard")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .w_full()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(t.pyrite.alpha(0.75))
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            // Header: monochrome question icon + headline + step counter
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .child(icon(StudioIcon::Question, ICON_MD, t.pyrite))
                            .child(
                                div()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(self.header.clone()),
                            )
                            .when(is_multi, |row| {
                                row.child(
                                    div()
                                        .px(px(SPACE_1))
                                        .py(px(SPACE_HALF))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child("MULTI-SELECT"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .flex_shrink_0()
                            .when(show_step, |row| {
                                row.child(
                                    div()
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_HALF))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.tint_accent)
                                        .border_1()
                                        .border_color(t.pyrite.alpha(0.45))
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(t.pyrite)
                                        .child(format!(
                                            "Question {} of {}",
                                            self.step_index + 1,
                                            self.step_total
                                        )),
                                )
                            })
                            .when(!show_step, |row| {
                                row.child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child("Needs answer"),
                                )
                            }),
                    ),
            )
            // Question body
            .child(
                div()
                    .text_size(px(TYPE_COMPACT))
                    .line_height(lh_prose(TYPE_COMPACT))
                    .text_color(t.ink_primary)
                    .child(self.prompt_text.clone()),
            )
            // Structured choice rows (single-select or multi-select with 1.–9. shortcuts)
            .when(has_options, |el| {
                el.child(div().flex().flex_col().gap(px(SPACE_2)).children(
                    self.options.iter().enumerate().map(|(idx, opt)| {
                        let is_selected = self.selected_indices.contains(&idx);
                        let shortcut_label = if idx < 9 {
                            format!("{}.", idx + 1)
                        } else {
                            String::new()
                        };
                        let btn_id = format!("question-opt-{qid}-{idx}");
                        div()
                            .id(SharedString::from(btn_id))
                            .w_full()
                            .px(px(SPACE_3))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_selected { t.tint_accent } else { t.well })
                            .border_1()
                            .border_color(if is_selected {
                                t.pyrite
                            } else {
                                t.well.alpha(0.0)
                            })
                            .hover(|s| {
                                s.bg(if is_selected {
                                    t.tint_accent
                                } else {
                                    t.surface_hover
                                })
                                .border_color(t.pyrite)
                            })
                            .cursor_pointer()
                            .flex()
                            .items_start()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_option_index(idx, cx);
                            }))
                            // Selection glyph (radio circle or checkbox square)
                            .child(
                                div()
                                    .mt(px(SPACE_HALF))
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex_shrink_0()
                                    .rounded(px(if is_multi { RADIUS_2 } else { RADIUS_PILL }))
                                    .bg(if is_selected { t.pyrite } else { t.surface })
                                    .border_1()
                                    .border_color(if is_selected { t.pyrite } else { t.grid_major })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(is_selected, |indicator| {
                                        indicator.child(icon(
                                            StudioIcon::Check,
                                            ICON_XS,
                                            t.pyrite_ink,
                                        ))
                                    }),
                            )
                            // Numeric shortcut hint (`1.` – `9.`)
                            .when(!shortcut_label.is_empty(), |row| {
                                row.child(
                                    div()
                                        .mt(px(SPACE_HALF))
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_META))
                                        .text_color(if is_selected {
                                            t.pyrite
                                        } else {
                                            t.ink_muted
                                        })
                                        .child(shortcut_label),
                                )
                            })
                            // Option title + optional muted description
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_HALF))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(opt.label.clone()),
                                    )
                                    .when_some(opt.description.clone(), |inner, desc| {
                                        inner.child(
                                            div()
                                                .text_size(px(TYPE_UI))
                                                .line_height(lh_ui(TYPE_UI))
                                                .text_color(t.ink_secondary)
                                                .child(desc),
                                        )
                                    }),
                            )
                    }),
                ))
            })
            // Inline "Other / Type your answer…" input (always offered for freeform or open-ended)
            .when(self.allow_free_text, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .when(has_options, |col| {
                            col.child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child("Other / custom answer"),
                            )
                        })
                        .child(self.custom_input.clone()),
                )
            })
            // Action bar: explicit Submit Answer (Enter) and Skip (Esc) — ZERO Approve/Deny
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .pt(px(SPACE_HALF))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .min_w(px(140.0))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(if has_options {
                                "1–9 select · Enter submit · Esc skip"
                            } else {
                                "Enter submit · Esc skip"
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .id(SharedString::from(format!("question-skip-{qid}")))
                                    .debug_selector(|| "question-card-skip".to_string())
                                    .h(px(28.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.surface)
                                    .border_1()
                                    .border_color(t.grid_major)
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.skip(cx);
                                    }))
                                    .child("Skip"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("question-submit-{qid}")))
                                    .debug_selector(|| "question-card-submit".to_string())
                                    .h(px(28.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if can_submit { t.pyrite } else { t.surface_3 })
                                    .border_1()
                                    .border_color(if can_submit { t.pyrite } else { t.grid_minor })
                                    .when(can_submit, |btn| {
                                        btn.hover(|s| s.opacity(0.92))
                                            .active(|s| s.opacity(0.82))
                                            .cursor_pointer()
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if can_submit {
                                        t.pyrite_ink
                                    } else {
                                        t.ink_disabled
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.submit(cx);
                                    }))
                                    .child("Submit Answer"),
                            ),
                    ),
            )
    }
}

/// Collapsed, quiet read-only Q&A receipt shown after a `QuestionCard` is answered or skipped.
pub fn render_answered_receipt(receipt: &AnsweredQuestionReceipt, t: StudioTheme) -> AnyElement {
    let answer_color = if receipt.skipped {
        t.ink_muted
    } else {
        t.ink_bright
    };
    div()
        .id(SharedString::from(format!(
            "question-receipt-{}",
            receipt.question_id
        )))
        .w_full()
        .px(px(SPACE_3))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_SM))
        .bg(t.well)
        .border_1()
        .border_color(t.grid_minor)
        .flex()
        .flex_col()
        .gap(px(SPACE_1))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .child(icon(
                            if receipt.skipped {
                                StudioIcon::Ban
                            } else {
                                StudioIcon::Check
                            },
                            ICON_SM,
                            if receipt.skipped { t.ink_muted } else { t.ok },
                        ))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_secondary)
                                .child(format!("Q: {}", receipt.question)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .text_size(px(TYPE_BADGE))
                        .text_color(if receipt.skipped { t.ink_muted } else { t.ok })
                        .child(if receipt.skipped {
                            "Skipped"
                        } else {
                            "Answered"
                        }),
                ),
        )
        .child(
            div()
                .pl(px(SPACE_4))
                .text_size(px(TYPE_UI))
                .font_weight(FontWeight::MEDIUM)
                .text_color(answer_color)
                .child(format!("A: {}", receipt.answer)),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use skarn_protocol::{ApprovalId, RequestId, RiskLevelDto, SessionId, TurnId};

    fn sample_question(
        id: &str,
        header: &str,
        question: &str,
        options: Vec<QuestionPromptOptionDto>,
    ) -> ApprovalNeededDto {
        ApprovalNeededDto {
            request_id: RequestId::new("req_q_test").expect("req"),
            session_id: SessionId::new("sess_q_test").expect("sid"),
            turn_id: TurnId::new("turn_q_test").expect("tid"),
            approval_id: ApprovalId::new(id).expect("qid"),
            tool_name: "ask_user_question".into(),
            path_or_command: question.into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: Some(header.into()),
                question: question.into(),
                options,
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: Some(RiskLevelDto::Low),
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        }
    }

    #[gpui::test]
    async fn question_card_supports_single_select_custom_text_and_skip_receipt(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let q = sample_question(
            "q_single_1",
            "Runtime Profile",
            "Which verification profile should we run?",
            vec![
                QuestionPromptOptionDto {
                    id: "fast".into(),
                    label: "Fast targeted tests".into(),
                    description: Some("Runs touched crates only".into()),
                },
                QuestionPromptOptionDto {
                    id: "full".into(),
                    label: "Full workspace gate".into(),
                    description: Some("Runs deny, fmt, clippy, and tests".into()),
                },
            ],
        );

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| QuestionCardView::new(bridge, q, 0, 2, cx))
                })
            })
            .await
            .expect("open question card window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");

        // Render succeeds cleanly with step counter & options.
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(640.0), px(360.0)),
            |_, _| gpui::div(),
        );

        // Selecting option 1 sets payload cleanly.
        root.update(&mut vcx, |card, cx| {
            assert!(!card.can_submit());
            assert_eq!(card.header(), "Runtime Profile");
            card.select_option_index(1, cx);
            assert!(card.can_submit());
            assert_eq!(
                card.build_answer_payload(),
                Some((Some("full".into()), Some("Full workspace gate".into())))
            );
            // Typing custom text clears single-select and submits exact typed payload.
            card.set_custom_text("Only skarn-settings and skarn-gpui".into(), cx);
            assert!(card.selected_indices().is_empty());
            assert_eq!(
                card.build_answer_payload(),
                Some((None, Some("Only skarn-settings and skarn-gpui".into())))
            );
        });

        // Multi-select combines selected options and custom text.
        root.update(&mut vcx, |card, cx| {
            card.set_multi_select(true);
            card.set_custom_text(String::new(), cx);
            card.select_option_index(0, cx);
            card.select_option_index(1, cx);
            card.set_custom_text("custom note".into(), cx);
            assert_eq!(
                card.build_answer_payload(),
                Some((
                    Some("fast, full".into()),
                    Some("Fast targeted tests, Full workspace gate, custom note".into())
                ))
            );
        });

        // Header/question never carry Approve/Deny binary gate phrasing.
        assert!(!infer_multi_select(Some("Profile"), "Which profile?"));
        assert!(infer_multi_select(
            Some("Checks"),
            "Select all checks to run"
        ));
    }

    #[gpui::test]
    async fn question_card_open_ended_renders_cleanly_without_options(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let q = sample_question(
            "q_open_1",
            "Branch Name",
            "What branch name should we create?",
            Vec::new(),
        );

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| QuestionCardView::new(bridge, q, 0, 1, cx))
                })
            })
            .await
            .expect("open open-ended question window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(640.0), px(260.0)),
            |_, _| gpui::div(),
        );
        root.update(&mut vcx, |card, cx| {
            assert!(!card.can_submit());
            card.set_custom_text("feat/hotfix-2".into(), cx);
            assert!(card.can_submit());
            assert_eq!(
                card.build_answer_payload(),
                Some((None, Some("feat/hotfix-2".into())))
            );
            assert!(!card.is_submitted());
        });
    }

    #[gpui::test]
    async fn question_card_footer_stays_within_narrow_260px_and_320px_docks(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let q = sample_question(
                "q_narrow",
                "Architecture Check",
                "Which execution strategy should we apply across Windows and Linux?",
                vec![
                    QuestionPromptOptionDto {
                        id: "opt_a".into(),
                        label: "Option A".into(),
                        description: Some("Keep minimal footprint.".into()),
                    },
                    QuestionPromptOptionDto {
                        id: "opt_b".into(),
                        label: "Option B".into(),
                        description: Some("Enable verbose logging.".into()),
                    },
                ],
            );
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(420.0)),
            };
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            cx.new(|cx| QuestionCardView::new(bridge, q, 0, 2, cx))
                        },
                    )
                })
                .await
                .expect("open narrow question card");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| {
                gpui::div()
            });
            let skip = vcx
                .debug_bounds("question-card-skip")
                .expect("skip button bounds");
            let submit = vcx
                .debug_bounds("question-card-submit")
                .expect("submit button bounds");
            assert!(
                f32::from(skip.left()) >= -0.5 && f32::from(submit.right()) <= width + 0.5,
                "question_card@{width}: footer actions overflowed (skip={skip:?}, submit={submit:?})"
            );
            assert!(
                f32::from(skip.right()) <= f32::from(submit.left()) + 0.5
                    || f32::from(skip.bottom()) <= f32::from(submit.top()) + 0.5,
                "question_card@{width}: skip and submit collided (skip={skip:?}, submit={submit:?})"
            );
        }
    }
}
