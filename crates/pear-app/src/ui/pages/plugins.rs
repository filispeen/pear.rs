use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use pear_core::AppCommand;
use pear_plugins::{PluginDescriptor, SettingField, SettingKind};
use serde_json::json;

use crate::app::AppShell;
use crate::theme::{YTM_CONTENT_MAX_WIDTH_PX, ytm_palette};

/// Plugins Manager screen with hot-toggle and auto-generated typed settings UI.
pub fn render_plugins(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let ytm = ytm_palette(cx.theme());
    let descriptors = shell.plugin_descriptors.clone();
    let total_count = descriptors.len();
    let enabled_count = descriptors.iter().filter(|d| d.enabled).count();
    let expanded_id = shell.expanded_plugin_id.as_deref();

    v_flex()
        .id("page-plugins-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .items_center()
        .px_8()
        .py_6()
        .child(
            v_flex()
                .w_full()
                .max_w(px(YTM_CONTENT_MAX_WIDTH_PX))
                .gap_5()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(30.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(ytm.text_primary)
                                        .child("Plugins Manager"),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(ytm.text_secondary)
                                        .child("Hot-toggle plugins without restarting and configure typed plugin settings."),
                                ),
                        )
                        .child(
                            div()
                                .px_3()
                                .py_1()
                                .rounded_full()
                                .bg(ytm.hover)
                                .border_1()
                                .border_color(ytm.divider)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(ytm.text_secondary)
                                .child(format!("{enabled_count} / {total_count} enabled")),
                        ),
                )
                .child(
                    v_flex()
                        .gap_3()
                        .children(descriptors.into_iter().enumerate().map(|(idx, desc)| {
                            let is_expanded = expanded_id == Some(desc.meta.id);
                            render_plugin_card(shell, idx, desc, is_expanded, cx)
                        })),
                ),
        )
}

fn render_plugin_card(
    shell: &AppShell,
    idx: usize,
    desc: PluginDescriptor,
    is_expanded: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let plugin_id = desc.meta.id;
    let is_enabled = desc.enabled;
    let has_settings = !desc.schema.is_empty();

    v_flex()
        .id(("plugin-card", idx))
        .w_full()
        .p_4()
        .gap_3()
        .rounded_lg()
        .bg(ytm.surface)
        .border_1()
        .border_color(ytm.divider)
        .child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap_4()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(ytm.text_primary)
                                        .child(desc.meta.name),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(ytm.hover)
                                        .text_xs()
                                        .text_color(ytm.text_secondary)
                                        .child(desc.meta.category.label()),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ytm.text_secondary)
                                .child(desc.meta.description),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when(has_settings, |row| {
                            row.child(
                                h_flex()
                                    .id(("plugin-cfg", idx))
                                    .h(px(30.0))
                                    .px_3()
                                    .items_center()
                                    .rounded_full()
                                    .border_1()
                                    .border_color(if is_expanded {
                                        ytm.pill_bg
                                    } else {
                                        ytm.border_strong
                                    })
                                    .bg(if is_expanded {
                                        ytm.hover_strong
                                    } else {
                                        ytm.hover
                                    })
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(ytm.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(ytm.hover_strong))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_plugin_config(plugin_id, window, cx);
                                    }))
                                    .child(if is_expanded { "Hide" } else { "Configure" }),
                            )
                        })
                        .child(
                            h_flex()
                                .id(("plugin-toggle", idx))
                                .h(px(30.0))
                                .px_3()
                                .items_center()
                                .rounded_full()
                                .when(is_enabled, |pill| {
                                    pill.bg(ytm.pill_bg)
                                        .text_color(ytm.pill_fg)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .hover(move |s| s.bg(ytm.pill_bg.opacity(0.88)))
                                })
                                .when(!is_enabled, |pill| {
                                    pill.bg(ytm.hover)
                                        .border_1()
                                        .border_color(ytm.border_strong)
                                        .text_color(ytm.text_primary)
                                        .font_weight(FontWeight::MEDIUM)
                                        .hover(move |s| s.bg(ytm.hover_strong))
                                })
                                .text_xs()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.dispatch(AppCommand::SetPluginEnabled {
                                        plugin_id: plugin_id.to_owned(),
                                        enabled: !is_enabled,
                                    });
                                }))
                                .child(if is_enabled { "Enabled" } else { "Disabled" }),
                        ),
                ),
        )
        .when(has_settings && is_expanded, |card| {
            let rows: Vec<AnyElement> = desc
                .schema
                .iter()
                .enumerate()
                .map(|(field_idx, field)| {
                    render_setting_row(shell, idx, field_idx, plugin_id, field, &desc, cx)
                })
                .collect();
            card.child(
                v_flex()
                    .w_full()
                    .pt_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(ytm.divider)
                    .children(rows),
            )
        })
        .into_any_element()
}

fn render_setting_row(
    shell: &AppShell,
    plugin_idx: usize,
    field_idx: usize,
    plugin_id: &'static str,
    field: &'static SettingField,
    desc: &PluginDescriptor,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let ytm = ytm_palette(cx.theme());
    let row_key = plugin_idx.saturating_mul(100).saturating_add(field_idx);
    let key = field.key;

    let control: AnyElement = match field.kind {
        SettingKind::Bool { default } => {
            let current = desc.settings.get_bool(key, default);
            Button::new(("ps-bool", row_key))
                .outline()
                .xsmall()
                .label(if current { "On" } else { "Off" })
                .selected(current)
                .toggled(current)
                .on_click(cx.listener(move |this, _, _, _| {
                    this.update_plugin_setting(plugin_id, key, json!(!current));
                }))
                .into_any_element()
        }
        SettingKind::Float {
            default,
            min,
            max,
            step,
            unit,
        } => {
            let current = desc.settings.get_f64(key, default);
            let dec = (current - step).clamp(min, max);
            let inc = (current + step).clamp(min, max);
            let formatted = if unit.is_empty() {
                format!("{current:.2}")
            } else {
                format!("{current:.2} {unit}")
            };
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new(("ps-fdec", row_key))
                        .outline()
                        .xsmall()
                        .label("-")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.update_plugin_setting(plugin_id, key, json!(dec));
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ytm.text_primary)
                        .child(formatted),
                )
                .child(
                    Button::new(("ps-finc", row_key))
                        .outline()
                        .xsmall()
                        .label("+")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.update_plugin_setting(plugin_id, key, json!(inc));
                        })),
                )
                .into_any_element()
        }
        SettingKind::Int {
            default,
            min,
            max,
            step,
            unit,
        } => {
            let current = desc.settings.get_i64(key, default);
            let dec = (current - step).clamp(min, max);
            let inc = (current + step).clamp(min, max);
            let formatted = if unit.is_empty() {
                format!("{current}")
            } else {
                format!("{current}{unit}")
            };
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new(("ps-idec", row_key))
                        .outline()
                        .xsmall()
                        .label("-")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.update_plugin_setting(plugin_id, key, json!(dec));
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ytm.text_primary)
                        .child(formatted),
                )
                .child(
                    Button::new(("ps-iinc", row_key))
                        .outline()
                        .xsmall()
                        .label("+")
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.update_plugin_setting(plugin_id, key, json!(inc));
                        })),
                )
                .into_any_element()
        }
        SettingKind::Select { default, options } => {
            let current = desc.settings.get_str(key, default);
            h_flex()
                .flex_wrap()
                .gap_1()
                .children(options.iter().copied().enumerate().map(|(opt_idx, opt)| {
                    let selected = current == opt;
                    let btn_id = row_key.saturating_mul(20).saturating_add(opt_idx);
                    Button::new(("ps-sel", btn_id))
                        .outline()
                        .xsmall()
                        .label(opt)
                        .selected(selected)
                        .toggled(selected)
                        .on_click(cx.listener(move |this, _, _, _| {
                            this.update_plugin_setting(plugin_id, key, json!(opt));
                        }))
                }))
                .into_any_element()
        }
        SettingKind::Text {
            default,
            placeholder,
            secret,
        } => {
            let map_key = (plugin_id.to_owned(), key.to_owned());
            if let Some(input_state) = shell.plugin_text_inputs.get(&map_key) {
                let is_configured = shell
                    .plugin_secret_configured
                    .get(&map_key)
                    .copied()
                    .unwrap_or(false);
                h_flex()
                    .items_center()
                    .gap_2()
                    .when(secret, |row| {
                        row.child(
                            div()
                                .text_xs()
                                .text_color(if is_configured {
                                    ytm.text_primary
                                } else {
                                    ytm.text_secondary
                                })
                                .child(if is_configured { "Configured" } else { "Not set" }),
                        )
                    })
                    .child(
                        div()
                            .w(px(220.0))
                            .min_w_0()
                            .child(Input::new(input_state).small()),
                    )
                    .child(
                        Button::new(("ps-text-save", row_key))
                            .outline()
                            .xsmall()
                            .label("Save")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.save_plugin_text_setting(plugin_id, key, secret, window, cx);
                            })),
                    )
                    .when(secret, |row| {
                        row.child(
                            Button::new(("ps-secret-clear", row_key))
                                .outline()
                                .xsmall()
                                .label("Clear")
                                .disabled(!is_configured)
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.clear_plugin_secret(plugin_id, key);
                                })),
                        )
                    })
                    .into_any_element()
            } else {
                let current = desc.settings.get_str(key, default);
                let shown = if current.is_empty() {
                    placeholder.to_owned()
                } else if secret {
                    "Configured".to_owned()
                } else {
                    current.to_owned()
                };
                div()
                    .text_xs()
                    .text_color(ytm.text_secondary)
                    .child(shown)
                    .into_any_element()
            }
        }
    };

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(ytm.text_primary)
                        .child(field.label),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(ytm.text_secondary)
                        .child(field.description),
                ),
        )
        .child(control)
        .into_any_element()
}
