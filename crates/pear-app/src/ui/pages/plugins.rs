use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div,
};
use pear_core::AppCommand;
use pear_plugins::{PluginDescriptor, SettingField, SettingKind};
use serde_json::json;

use crate::app::AppShell;

/// Plugins Manager screen with hot-toggle and auto-generated typed settings UI.
pub fn render_plugins(shell: &AppShell, cx: &mut Context<AppShell>) -> impl IntoElement {
    let descriptors = shell.plugin_manager.descriptors();
    let total_count = descriptors.len();
    let enabled_count = descriptors.iter().filter(|d| d.enabled).count();
    let expanded_id = shell.expanded_plugin_id.as_deref();

    v_flex()
        .id("page-plugins-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .p_6()
        .gap_5()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .child("Plugins Manager"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("Hot-toggle plugins without restarting and configure typed plugin settings."),
                        ),
                )
                .child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .bg(cx.theme().secondary)
                        .text_xs()
                        .child(format!("{enabled_count} / {total_count} enabled")),
                ),
        )
        .child(
            v_flex()
                .gap_2()
                .children(descriptors.into_iter().enumerate().map(|(idx, desc)| {
                    let is_expanded = expanded_id == Some(desc.meta.id);
                    render_plugin_card(idx, desc, is_expanded, cx)
                })),
        )
}

fn render_plugin_card(
    idx: usize,
    desc: PluginDescriptor,
    is_expanded: bool,
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let plugin_id = desc.meta.id;
    let is_enabled = desc.enabled;
    let has_settings = !desc.schema.is_empty();

    v_flex()
        .id(("plugin-card", idx))
        .w_full()
        .p_4()
        .gap_3()
        .rounded_lg()
        .bg(cx.theme().sidebar)
        .border_1()
        .border_color(if is_enabled {
            cx.theme().primary
        } else {
            cx.theme().border
        })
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
                                        .child(desc.meta.name),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .rounded_sm()
                                        .bg(cx.theme().secondary)
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(desc.meta.category.label()),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(desc.meta.description),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when(has_settings, |row| {
                            row.child(
                                Button::new(("plugin-cfg", idx))
                                    .outline()
                                    .small()
                                    .label(if is_expanded { "Hide" } else { "Configure" })
                                    .selected(is_expanded)
                                    .toggled(is_expanded)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if this.expanded_plugin_id.as_deref() == Some(plugin_id) {
                                            this.expanded_plugin_id = None;
                                        } else {
                                            this.expanded_plugin_id = Some(plugin_id.to_owned());
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new(("plugin-toggle", idx))
                                .outline()
                                .small()
                                .label(if is_enabled { "Enabled" } else { "Disabled" })
                                .selected(is_enabled)
                                .toggled(is_enabled)
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.dispatch(AppCommand::SetPluginEnabled {
                                        plugin_id: plugin_id.to_owned(),
                                        enabled: !is_enabled,
                                    });
                                })),
                        ),
                ),
        )
        .when(has_settings && is_expanded, |card| {
            let rows: Vec<AnyElement> = desc
                .schema
                .iter()
                .enumerate()
                .map(|(field_idx, field)| {
                    render_setting_row(idx, field_idx, plugin_id, field, &desc, cx)
                })
                .collect();
            card.child(
                v_flex()
                    .w_full()
                    .pt_3()
                    .gap_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .children(rows),
            )
        })
        .into_any_element()
}

fn render_setting_row(
    plugin_idx: usize,
    field_idx: usize,
    plugin_id: &'static str,
    field: &'static SettingField,
    desc: &PluginDescriptor,
    cx: &mut Context<AppShell>,
) -> AnyElement {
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.update_plugin_setting(plugin_id, key, json!(!current), cx);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_plugin_setting(plugin_id, key, json!(dec), cx);
                        })),
                )
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(formatted))
                .child(
                    Button::new(("ps-finc", row_key))
                        .outline()
                        .xsmall()
                        .label("+")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_plugin_setting(plugin_id, key, json!(inc), cx);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_plugin_setting(plugin_id, key, json!(dec), cx);
                        })),
                )
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(formatted))
                .child(
                    Button::new(("ps-iinc", row_key))
                        .outline()
                        .xsmall()
                        .label("+")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_plugin_setting(plugin_id, key, json!(inc), cx);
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
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_plugin_setting(plugin_id, key, json!(opt), cx);
                        }))
                }))
                .into_any_element()
        }
        SettingKind::Text {
            default,
            placeholder,
            secret,
        } => {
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
                .text_color(cx.theme().muted_foreground)
                .child(shown)
                .into_any_element()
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
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).child(field.label))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(field.description),
                ),
        )
        .child(control)
        .into_any_element()
}
