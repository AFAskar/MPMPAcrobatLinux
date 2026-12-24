use crate::combat::{
    default_roll_die, parse_formula, parse_optional_adjustment, parse_signed_int,
    reroll_strike_with_rng, roll_action_with_rng, roll_all_with_rng, roll_check_with_rng, signed,
    ActionRollResult, AttackRollKind, CheckKind, CombatCondition, CombatDashboardState,
    CombatSheetSnapshot, ConditionRollEffect, CritMode, DamageCondition, ExtraDamageSource,
    RollMode, SheetAttack, StrikeRollResult, DAMAGE_TYPES,
};
use crate::ui::theme::{self, Palette};
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};

#[derive(Clone, Debug)]
pub enum SheetMutation {
    AdjustNumericField {
        field: String,
        delta: i32,
        min: i32,
        max_field: Option<String>,
        blank_default_from_field: Option<String>,
    },
    CopyField {
        from_field: String,
        to_field: String,
    },
    ActivateField {
        field: String,
        widget_index: usize,
    },
    RunCommand {
        action: &'static str,
    },
    CopyText {
        text: String,
    },
}

fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0_f32, p.card_stroke))
        .corner_radius(CornerRadius::same(theme::units::CORNER_RADIUS))
        .inner_margin(Margin::same(theme::units::LARGE_SPACING as i8))
}

fn sub_card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.panel_bg)
        .stroke(Stroke::new(1.0_f32, p.card_stroke))
        .corner_radius(CornerRadius::same(theme::units::CORNER_RADIUS))
        .inner_margin(Margin::same(theme::units::LARGE_SPACING as i8))
}

fn crit_color(p: &Palette) -> (Color32, Color32) {
    // Breeze ForegroundVisited purple accent for critical hit styling
    if p.canvas_bg.r() < 128 {
        (
            Color32::from_rgb(186, 134, 212),
            Color32::from_rgba_unmultiplied(155, 89, 182, 42),
        )
    } else {
        (
            Color32::from_rgb(122, 62, 148),
            Color32::from_rgba_unmultiplied(155, 89, 182, 24),
        )
    }
}

fn ability_columns(width: f32) -> usize {
    // Keep the six ability cards in complete rows, including proficient saves.
    match width {
        w if w >= 1200. => 6,
        w if w >= 600. => 3,
        w if w >= 400. => 2,
        _ => 1,
    }
}

pub fn draw_combat_dashboard(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    p: &Palette,
    snapshot: &CombatSheetSnapshot,
    state: &mut CombatDashboardState,
    mutations: &mut Vec<SheetMutation>,
) {
    state.prune_stale_turn_results(snapshot);

    // Keyboard shortcuts when no text field has focus
    if ui.is_enabled()
        && !ctx.wants_keyboard_input()
        && ctx.memory(|m| m.top_modal_layer().is_none())
    {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space)) {
            if let Err(err) = roll_all_with_rng(snapshot, state, &mut default_roll_die) {
                state.last_error = Some(err);
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::H)) {
            state.history_open = !state.history_open;
        }
    }

    // Header action bar
    card_frame(p).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            let char_name = if snapshot.name.trim().is_empty() {
                "Character"
            } else {
                snapshot.name.trim()
            };
            ui.label(
                RichText::new(format!("⚔ {char_name}"))
                    .strong()
                    .size(18.0)
                    .color(p.text_primary),
            );
            if !snapshot.class_and_levels.trim().is_empty() {
                ui.label(
                    RichText::new(snapshot.class_and_levels.trim())
                        .small()
                        .color(p.text_secondary),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            if theme::accent_button(ui, p, "Roll All (Space)").clicked() {
                if let Err(err) = roll_all_with_rng(snapshot, state, &mut default_roll_die) {
                    state.last_error = Some(err);
                }
            }
            let has_turn = !state.current_turn.is_empty();
            if ui
                .add_enabled(has_turn, egui::Button::new("Copy Breakdown"))
                .clicked()
            {
                let text = state.format_turn_breakdown();
                if !text.is_empty() {
                    mutations.push(SheetMutation::CopyText { text });
                }
            }
            if ui
                .selectable_label(
                    state.history_open,
                    format!("History ({})", state.history.len()),
                )
                .on_hover_text("Toggle roll history (H)")
                .clicked()
            {
                state.history_open = !state.history_open;
            }
            if ui.button("Long Rest").clicked() {
                mutations.push(SheetMutation::RunCommand {
                    action: "long_rest",
                });
            }
            if ui.button("Short Rest").clicked() {
                mutations.push(SheetMutation::RunCommand {
                    action: "short_rest",
                });
            }
        });

        ui.add_space(8.0);

        // Vitals & Live HP strip (all directly backed by the MPMB sheet!)
        ui.horizontal_wrapped(|ui| {
            let (eff_ac, ac_delta) = state.effective_ac(&snapshot.ac);
            let ac_label = if ac_delta != 0 {
                format!("{eff_ac} ({})", signed(ac_delta))
            } else {
                eff_ac
            };
            vital_chip(ui, p, "AC", &ac_label, ac_delta != 0);

            // Clickable Initiative chip
            let init_val = if snapshot.init.trim().is_empty() {
                "—"
            } else {
                snapshot.init.trim()
            };
            if ui
                .button(format!("Init {init_val} 🎲"))
                .on_hover_text("Roll Initiative (1d20 + Init)")
                .clicked()
            {
                let bonus = parse_signed_int(init_val).unwrap_or(0);
                roll_check_with_rng(
                    state,
                    "Initiative",
                    bonus,
                    RollMode::Normal,
                    CheckKind::Initiative,
                    &mut default_roll_die,
                );
            }

            if !snapshot.speed.trim().is_empty() {
                vital_chip(ui, p, "Speed", snapshot.speed.trim(), false);
            }
            if !snapshot.proficiency.trim().is_empty() {
                vital_chip(ui, p, "Prof", snapshot.proficiency.trim(), false);
            }
            if !snapshot.spellcasting.dc1.trim().is_empty() {
                vital_chip(ui, p, "Spell DC", snapshot.spellcasting.dc1.trim(), true);
            }

            // Inspiration toggle (writes directly to sheet)
            let insp_btn = if snapshot.inspiration {
                egui::Button::new(RichText::new("★ Inspired").color(p.accent_text).strong())
                    .fill(p.accent)
            } else {
                egui::Button::new("☆ Inspiration")
            };
            if ui
                .add(insp_btn)
                .on_hover_text("Toggle Inspiration on sheet")
                .clicked()
            {
                mutations.push(SheetMutation::ActivateField {
                    field: "Inspiration".into(),
                    widget_index: 0,
                });
            }

            ui.separator();

            // Live HP controls
            let hp_cur = parse_signed_int(&snapshot.hp_current).unwrap_or(0);
            let hp_max = parse_signed_int(&snapshot.hp_max).unwrap_or(0);
            let hp_temp = snapshot.hp_temp.trim();
            let hp_color = if hp_max > 0 {
                let pct = (hp_cur as f32) / (hp_max as f32);
                if pct <= 0.25 {
                    p.err
                } else if pct <= 0.50 {
                    p.warn
                } else {
                    p.ok
                }
            } else {
                p.text_primary
            };
            ui.label(
                RichText::new(format!(
                    "HP {}/{}",
                    if snapshot.hp_current.trim().is_empty() {
                        "—"
                    } else {
                        snapshot.hp_current.trim()
                    },
                    if snapshot.hp_max.trim().is_empty() {
                        "—"
                    } else {
                        snapshot.hp_max.trim()
                    }
                ))
                .strong()
                .size(15.0)
                .color(hp_color),
            );
            if !hp_temp.is_empty() && hp_temp != "0" {
                theme::status_pill(ui, &format!("+{hp_temp} temp"), p.accent, p.accent_soft);
            }
            for delta in [-5, -1, 1, 5] {
                let lbl = if delta > 0 {
                    format!("+{delta}")
                } else {
                    format!("{delta}")
                };
                if ui.button(lbl).clicked() {
                    mutations.push(SheetMutation::AdjustNumericField {
                        field: "HP Current".into(),
                        delta,
                        min: 0,
                        max_field: Some("HP Max".into()),
                        blank_default_from_field: Some("HP Max".into()),
                    });
                }
            }
            if hp_max > 0 && ui.small_button("Full").clicked() {
                mutations.push(SheetMutation::CopyField {
                    from_field: "HP Max".into(),
                    to_field: "HP Current".into(),
                });
            }
        });

        if let Some(err) = &state.last_error {
            ui.add_space(4.0);
            ui.label(RichText::new(err).color(p.err).small());
        }
    });

    ui.add_space(8.0);

    // Sticky Turn Totals Banner
    if !state.current_turn.is_empty() {
        let totals = state.turn_totals();
        let (crit_fg, crit_bg) = crit_color(p);
        card_frame(p).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("TURN TOTAL")
                        .small()
                        .strong()
                        .color(p.text_muted),
                );
                ui.label(
                    RichText::new(totals.total_damage.to_string())
                        .strong()
                        .size(28.0)
                        .color(p.accent),
                );
                ui.label(RichText::new("dmg").color(p.text_secondary));
                ui.separator();
                for (dtype, amt) in &totals.by_type {
                    theme::status_pill(ui, &format!("{amt} {dtype}"), p.text_primary, p.panel_bg);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("Clear Turn").clicked() {
                        state.current_turn.clear();
                    }
                });
            });
            if !totals.warnings.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!("⚠ Incomplete total: {}", totals.warnings.join(" ")))
                        .small()
                        .color(p.warn),
                );
            }
            if !totals.strike_chips.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (name, summary, is_crit, is_miss) in &totals.strike_chips {
                        let (fg, bg) = if *is_crit {
                            (crit_fg, crit_bg)
                        } else if *is_miss {
                            (p.err, p.err_bg)
                        } else {
                            (p.text_secondary, p.panel_bg)
                        };
                        theme::status_pill(ui, &format!("{name}: {summary}"), fg, bg);
                    }
                });
            }
        });
        ui.add_space(8.0);
    }

    // Main scrollable body
    egui::ScrollArea::vertical()
        .id_salt("combat_dashboard_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if state.history_open {
                draw_history_card(ui, p, state, mutations);
                ui.add_space(8.0);
            }

            // Primary Character Attacks Card
            card_frame(p).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ATTACKS & ACTIONS (FROM SHEET)")
                            .small()
                            .strong()
                            .color(p.accent),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new("Sheet is source of truth")
                                .small()
                                .color(p.text_muted),
                        );
                    });
                });
                ui.add_space(6.0);

                if snapshot.attacks.is_empty() {
                    ui.label(
                        RichText::new(
                            "No attacks found on the sheet yet. Add weapons or cantrips on the PDF sheet and they will appear here automatically.",
                        )
                        .color(p.text_muted),
                    );
                } else {
                    for atk in &snapshot.attacks {
                        draw_attack_block(ui, p, snapshot, atk, state);
                        ui.add_space(6.0);
                    }
                }
            });

            // Companion Cards (if MPMB sheet has companion pages)
            for comp in &snapshot.companions {
                ui.add_space(8.0);
                card_frame(p).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("COMPANION — {}", comp.name))
                                .small()
                                .strong()
                                .color(p.accent),
                        );
                        if !comp.ac.trim().is_empty() {
                            vital_chip(ui, p, "AC", comp.ac.trim(), false);
                        }
                        if !comp.hp_current.trim().is_empty() || !comp.hp_max.trim().is_empty() {
                            vital_chip(
                                ui,
                                p,
                                "HP",
                                &format!("{}/{}", comp.hp_current.trim(), comp.hp_max.trim()),
                                false,
                            );
                            for delta in [-5, -1, 1, 5] {
                                let lbl = if delta > 0 {
                                    format!("+{delta}")
                                } else {
                                    format!("{delta}")
                                };
                                if ui.small_button(lbl).clicked() {
                                    mutations.push(SheetMutation::AdjustNumericField {
                                        field: comp.hp_field.clone(),
                                        delta,
                                        min: 0,
                                        max_field: Some(format!("{}Comp.Use.HP.Max", comp.prefix)),
                                        blank_default_from_field: Some(format!(
                                            "{}Comp.Use.HP.Max",
                                            comp.prefix
                                        )),
                                    });
                                }
                            }
                        }
                    });
                    ui.add_space(6.0);
                    for atk in &comp.attacks {
                        draw_attack_block(ui, p, snapshot, atk, state);
                        ui.add_space(6.0);
                    }
                });
            }

            ui.add_space(8.0);

            // Conditions & Extra Damage Modifiers (two-column when wide)
            if ui.available_width() >= 760.0 {
                ui.columns(2, |cols| {
                    draw_conditions_card(&mut cols[0], p, state);
                    draw_extra_sources_card(&mut cols[1], p, snapshot, state);
                });
            } else {
                draw_conditions_card(ui, p, state);
                ui.add_space(8.0);
                draw_extra_sources_card(ui, p, snapshot, state);
            }

            ui.add_space(8.0);

            // Sheet Resources, Spell Slots & Quick Saves/Abilities
            draw_resources_and_slots_card(ui, p, snapshot, mutations);

            ui.add_space(8.0);

            // Quick Saves & Ability Checks Strip
            if !snapshot.abilities.is_empty() {
                card_frame(p).show(ui, |ui| {
                    ui.label(
                        RichText::new("QUICK ABILITY CHECKS & SAVES")
                            .small()
                            .strong()
                            .color(p.accent),
                    );
                    ui.add_space(6.0);
                    let columns = ability_columns(ui.available_width());
                    for row in snapshot.abilities.chunks(columns) {
                        ui.columns(columns, |cols| {
                            for (col, ab) in cols.iter_mut().zip(row) {
                                sub_card_frame(p).show(col, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.label(
                                        RichText::new(format!("{} ({})", ab.label, ab.score))
                                            .small()
                                            .strong()
                                            .color(p.text_muted),
                                    );
                                    ui.horizontal_wrapped(|ui| {
                                        let mod_txt = if ab.modifier.trim().is_empty() {
                                            "+0"
                                        } else {
                                            ab.modifier.trim()
                                        };
                                        if ui
                                            .small_button(format!("Check {mod_txt}"))
                                            .clicked()
                                        {
                                            let b = parse_signed_int(mod_txt).unwrap_or(0);
                                            roll_check_with_rng(
                                                state,
                                                &format!("{} Check", ab.label),
                                                b,
                                                RollMode::Normal,
                                                CheckKind::AbilityCheck,
                                                &mut default_roll_die,
                                            );
                                        }
                                        let save_txt = if ab.save_mod.trim().is_empty() {
                                            mod_txt
                                        } else {
                                            ab.save_mod.trim()
                                        };
                                        let star = if ab.save_prof { "• " } else { "" };
                                        if ui
                                            .small_button(format!("Save {star}{save_txt}"))
                                            .clicked()
                                        {
                                            let b = parse_signed_int(save_txt).unwrap_or(0);
                                            roll_check_with_rng(
                                                state,
                                                &format!("{} Save", ab.label),
                                                b,
                                                RollMode::Normal,
                                                CheckKind::SavingThrow,
                                                &mut default_roll_die,
                                            );
                                        }
                                    });
                                });
                            }
                        });
                    }
                });
                ui.add_space(8.0);
            }

            // Collapsible Currency (directly synced with MPMB sheet)
            card_frame(p).show(ui, |ui| {
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "Currency (Sheet) — {} GP",
                        if snapshot.currency.gp.trim().is_empty() {
                            "0"
                        } else {
                            snapshot.currency.gp.trim()
                        }
                    ))
                    .strong(),
                )
                .default_open(false)
                .show(ui, |ui| {
                    let coins = [
                        ("CP", "Copper Pieces", &snapshot.currency.cp),
                        ("SP", "Silver Pieces", &snapshot.currency.sp),
                        ("EP", "Electrum Pieces", &snapshot.currency.ep),
                        ("GP", "Gold Pieces", &snapshot.currency.gp),
                        ("PP", "Platinum Pieces", &snapshot.currency.pp),
                    ];
                    ui.horizontal_wrapped(|ui| {
                        for (lbl, field, val) in coins {
                            let cur = parse_signed_int(val).unwrap_or(0);
                            sub_card_frame(p).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(lbl).strong().color(p.accent));
                                    if ui.small_button("−").clicked() {
                                        mutations.push(SheetMutation::AdjustNumericField {
                                            field: field.into(),
                                            delta: -1,
                                            min: 0,
                                            max_field: None,
                                            blank_default_from_field: None,
                                        });
                                    }
                                    ui.label(RichText::new(cur.to_string()).strong());
                                    if ui.small_button("+").clicked() {
                                        mutations.push(SheetMutation::AdjustNumericField {
                                            field: field.into(),
                                            delta: 1,
                                            min: 0,
                                            max_field: None,
                                            blank_default_from_field: None,
                                        });
                                    }
                                });
                            });
                        }
                    });
                });
            });
        });
}

fn vital_chip(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str, highlight: bool) {
    egui::Frame::new()
        .fill(if highlight { p.accent_soft } else { p.panel_bg })
        .stroke(Stroke::new(
            1.0_f32,
            if highlight { p.accent } else { p.card_stroke },
        ))
        .corner_radius(CornerRadius::same(theme::units::CORNER_RADIUS))
        .inner_margin(Margin::symmetric(theme::units::LARGE_SPACING as i8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(RichText::new(label).small().color(p.text_muted));
                ui.label(RichText::new(value).strong().color(if highlight {
                    p.accent
                } else {
                    p.text_primary
                }));
            });
        });
}

fn draw_attack_block(
    ui: &mut egui::Ui,
    p: &Palette,
    snapshot: &CombatSheetSnapshot,
    atk: &SheetAttack,
    state: &mut CombatDashboardState,
) {
    sub_card_frame(p).show(ui, |ui| {
        let mut trigger_roll = false;
        let mut reroll_idx: Option<usize> = None;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&atk.name).strong().size(15.0));
            if !atk.to_hit.trim().is_empty() {
                theme::status_pill(ui, atk.to_hit.trim(), p.accent, p.accent_soft);
            }
            if !atk.damage.trim().is_empty() {
                let dmg_lbl = if atk.damage_type.trim().is_empty() {
                    atk.damage.trim().to_string()
                } else {
                    format!("{} {}", atk.damage.trim(), atk.damage_type.trim())
                };
                theme::status_pill(ui, &dmg_lbl, p.text_primary, p.card_bg);
            }
            if !atk.range.trim().is_empty() {
                ui.label(RichText::new(atk.range.trim()).small().color(p.text_muted));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::accent_button(ui, p, "Roll").clicked() {
                    trigger_roll = true;
                }

                let prefs = state.prefs_for_mut(&atk.key);

                // Attack count (Extra Attack)
                egui::ComboBox::from_id_salt(format!("cnt_{}", atk.key))
                    .width(48.0)
                    .selected_text(format!("{}x", prefs.repeat_count))
                    .show_ui(ui, |ui| {
                        for n in 1..=6u8 {
                            ui.selectable_value(&mut prefs.repeat_count, n, format!("{n}x"));
                        }
                    });

                // Roll Mode (Normal / Adv / Dis / 3d20)
                if matches!(atk.roll_kind(), AttackRollKind::AttackRoll { .. }) {
                    egui::ComboBox::from_id_salt(format!("mode_{}", atk.key))
                        .width(68.0)
                        .selected_text(prefs.roll_mode.label())
                        .show_ui(ui, |ui| {
                            for m in [
                                RollMode::Normal,
                                RollMode::Advantage,
                                RollMode::Disadvantage,
                                RollMode::SuperAdvantage,
                            ] {
                                ui.selectable_value(&mut prefs.roll_mode, m, m.label());
                            }
                        });

                    // Crit threshold
                    egui::ComboBox::from_id_salt(format!("crit_{}", atk.key))
                        .width(64.0)
                        .selected_text(format!("Crit {}+", prefs.crit_threshold))
                        .show_ui(ui, |ui| {
                            for c in [20u8, 19, 18] {
                                ui.selectable_value(
                                    &mut prefs.crit_threshold,
                                    c,
                                    format!("Crit {c}+"),
                                );
                            }
                        });
                }
            });
        });

        if !atk.description.trim().is_empty() {
            ui.label(
                RichText::new(atk.description.trim())
                    .small()
                    .color(p.text_muted),
            );
        }

        // Inline roll result if rolled this turn
        if let Some(res) = state.current_turn.get(&atk.key).cloned() {
            ui.add_space(6.0);
            draw_inline_action_result(ui, p, &res, &mut reroll_idx);
        }

        if trigger_roll {
            if let Err(err) = roll_action_with_rng(snapshot, state, &atk.key, &mut default_roll_die)
            {
                state.last_error = Some(err);
            }
        } else if let Some(idx) = reroll_idx {
            if let Err(err) =
                reroll_strike_with_rng(snapshot, state, &atk.key, idx, &mut default_roll_die)
            {
                state.last_error = Some(err);
            }
        }
    });
}

fn draw_inline_action_result(
    ui: &mut egui::Ui,
    p: &Palette,
    res: &ActionRollResult,
    reroll_idx: &mut Option<usize>,
) {
    if res.strikes.len() > 1 {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Action Total: {} dmg", res.total_damage))
                    .strong()
                    .color(p.accent),
            );
            for (dtype, amt) in &res.by_type {
                theme::status_pill(ui, &format!("{amt} {dtype}"), p.text_secondary, p.card_bg);
            }
        });
        ui.add_space(4.0);
    }

    for (idx, strike) in res.strikes.iter().enumerate() {
        draw_strike_card(ui, p, strike, idx, res.strikes.len() > 1, reroll_idx);
        if idx + 1 < res.strikes.len() {
            ui.add_space(4.0);
        }
    }
}

fn draw_strike_card(
    ui: &mut egui::Ui,
    p: &Palette,
    st: &StrikeRollResult,
    idx: usize,
    show_label: bool,
    reroll_idx: &mut Option<usize>,
) {
    let (crit_fg, crit_bg) = crit_color(p);
    let border = if st.critical {
        crit_fg
    } else if st.natural_one {
        p.err
    } else {
        p.card_stroke
    };
    egui::Frame::new()
        .fill(p.card_bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(theme::units::CORNER_RADIUS))
        .inner_margin(Margin::same(theme::units::LARGE_SPACING as i8))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if show_label {
                    ui.label(RichText::new(&st.label).strong().small());
                }
                match &st.roll_kind {
                    AttackRollKind::AttackRoll { .. } => {
                        // Show d20 dice badges
                        for (di, &die) in st.d20_rolls.iter().enumerate() {
                            let kept = di == st.kept_index;
                            let (fg, bg) = if kept && st.critical {
                                (crit_fg, crit_bg)
                            } else if kept && st.natural_one {
                                (p.err, p.err_bg)
                            } else if kept {
                                (p.accent, p.accent_soft)
                            } else {
                                (p.text_muted, p.panel_bg)
                            };
                            theme::status_pill(ui, &format!("d20:{die}"), fg, bg);
                        }
                        let total_bonus = st.base_bonus.saturating_add(st.adjustment_total);
                        ui.label(
                            RichText::new(format!(
                                "{} {} = {}",
                                st.kept_d20,
                                signed(total_bonus),
                                st.attack_total
                            ))
                            .strong()
                            .size(15.0)
                            .color(p.text_primary),
                        );
                        ui.label(RichText::new("to hit").small().color(p.text_muted));
                        if st.critical {
                            theme::status_pill(ui, "CRITICAL", crit_fg, crit_bg);
                        } else if st.natural_one {
                            theme::status_pill(ui, "MISS (NAT 1)", p.err, p.err_bg);
                        }
                    }
                    AttackRollKind::Save { ability, dc } => {
                        let ab = ability.as_deref().unwrap_or("Save");
                        theme::status_pill(ui, &format!("{ab} DC {dc}"), p.accent, p.accent_soft);
                    }
                    AttackRollKind::Direct => {
                        theme::status_pill(ui, "Direct Damage", p.text_secondary, p.panel_bg);
                    }
                    AttackRollKind::Unsupported { raw } => {
                        theme::status_pill(ui, &format!("Unsupported ({raw})"), p.warn, p.warn_bg);
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("↻")
                        .on_hover_text("Reroll this strike")
                        .clicked()
                    {
                        *reroll_idx = Some(idx);
                    }
                    if st.hit {
                        ui.label(
                            RichText::new(format!("{} dmg", st.total_damage))
                                .strong()
                                .size(18.0)
                                .color(p.accent),
                        );
                    }
                });
            });

            if let Some(warn) = &st.warning {
                ui.add_space(4.0);
                ui.label(RichText::new(warn).small().color(p.warn));
            }
            if st.hit && !st.damage_rows.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for (dtype, amt) in &st.by_type {
                        theme::status_pill(
                            ui,
                            &format!("{amt} {dtype}"),
                            p.text_secondary,
                            p.panel_bg,
                        );
                    }
                });
                egui::CollapsingHeader::new(
                    RichText::new("Damage dice breakdown")
                        .small()
                        .color(p.text_muted),
                )
                .id_salt(format!("dmg_detail_{}_{idx}", st.label))
                .default_open(false)
                .show(ui, |ui| {
                    for row in &st.damage_rows {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&row.name).small().strong());
                            ui.label(
                                RichText::new(format!("[{}]", row.damage_type))
                                    .small()
                                    .color(p.text_muted),
                            );
                            let dice_desc: Vec<String> = row
                                .terms
                                .iter()
                                .map(|t| {
                                    let sgn = if t.sign < 0 { "-" } else { "+" };
                                    if let Some(sides) = t.sides {
                                        let rs = t
                                            .rolls
                                            .iter()
                                            .map(|v| v.to_string())
                                            .collect::<Vec<_>>()
                                            .join(",");
                                        format!("{sgn}d{sides}[{rs}]")
                                    } else {
                                        format!("{sgn}{}", t.flat.unwrap_or(0))
                                    }
                                })
                                .collect();
                            ui.label(
                                RichText::new(dice_desc.join(" "))
                                    .small()
                                    .monospace()
                                    .color(p.text_secondary),
                            );
                            ui.label(
                                RichText::new(format!("= {}", row.total))
                                    .small()
                                    .strong()
                                    .color(p.accent),
                            );
                        });
                    }
                    if !st.excluded_sources.is_empty() {
                        ui.label(
                            RichText::new(format!(
                                "Not triggered: {}",
                                st.excluded_sources.join(", ")
                            ))
                            .small()
                            .color(p.text_muted),
                        );
                    }
                });
            }
        });
}

fn draw_conditions_card(ui: &mut egui::Ui, p: &Palette, state: &mut CombatDashboardState) {
    card_frame(p).show(ui, |ui| {
        let active_count = state.conditions.iter().filter(|c| c.active).count();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("CONDITIONS ({active_count} active)"))
                    .small()
                    .strong()
                    .color(p.accent),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if active_count > 0 && ui.small_button("Clear Active").clicked() {
                    for c in &mut state.conditions {
                        c.active = false;
                    }
                }
            });
        });
        ui.add_space(6.0);

        ui.horizontal_wrapped(|ui| {
            for cond in &mut state.conditions {
                let mut desc_parts = Vec::new();
                if cond.effect != ConditionRollEffect::None {
                    desc_parts.push(cond.effect.label().to_string());
                }
                if !cond.to_hit_adjustment.is_empty() {
                    desc_parts.push(format!("Hit {}", cond.to_hit_adjustment));
                }
                if !cond.damage_formula.is_empty() {
                    desc_parts.push(format!("Dmg +{}", cond.damage_formula));
                }
                if cond.ac_mod != 0 {
                    desc_parts.push(format!("AC {}", signed(cond.ac_mod)));
                }
                let hover = if desc_parts.is_empty() {
                    cond.note.clone()
                } else {
                    format!("{}\n{}", desc_parts.join(" · "), cond.note)
                };
                let btn = ui
                    .selectable_label(cond.active, &cond.name)
                    .on_hover_text(hover);
                if btn.clicked() {
                    cond.active = !cond.active;
                }
            }
        });

        ui.add_space(6.0);
        egui::CollapsingHeader::new(RichText::new("+ Add custom condition").small())
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_cond_name)
                            .hint_text("Name (e.g. Shield, GWM)")
                            .desired_width(130.0),
                    );
                    egui::ComboBox::from_id_salt("draft_cond_effect")
                        .width(95.0)
                        .selected_text(state.draft_cond_effect.label())
                        .show_ui(ui, |ui| {
                            for e in [
                                ConditionRollEffect::None,
                                ConditionRollEffect::Advantage,
                                ConditionRollEffect::ExtraDie,
                                ConditionRollEffect::Disadvantage,
                            ] {
                                ui.selectable_value(&mut state.draft_cond_effect, e, e.label());
                            }
                        });
                });
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_cond_to_hit)
                            .hint_text("To-hit (e.g. -5, +1d4)")
                            .desired_width(100.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_cond_damage)
                            .hint_text("Dmg (e.g. 10, 1d6)")
                            .desired_width(90.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_cond_ac)
                            .hint_text("AC mod")
                            .desired_width(48.0),
                    );
                    if ui.small_button("Add").clicked() {
                        let name = state.draft_cond_name.trim().to_string();
                        if !name.is_empty() {
                            let to_hit_ok =
                                parse_optional_adjustment(&state.draft_cond_to_hit).is_ok();
                            let dmg_ok = state.draft_cond_damage.trim().is_empty()
                                || parse_formula(&state.draft_cond_damage).is_ok();
                            if to_hit_ok && dmg_ok {
                                let id = format!("custom_{}", state.next_id);
                                state.next_id += 1;
                                let ac_mod = parse_signed_int(&state.draft_cond_ac)
                                    .unwrap_or(0)
                                    .clamp(-100, 100);
                                state.conditions.push(CombatCondition {
                                    id,
                                    name,
                                    active: true,
                                    effect: state.draft_cond_effect,
                                    to_hit_adjustment: state.draft_cond_to_hit.trim().to_string(),
                                    damage_formula: state.draft_cond_damage.trim().to_string(),
                                    damage_type: "primary".into(),
                                    damage_crit: CritMode::NoDouble,
                                    ac_mod,
                                    note: String::new(),
                                    actor_scope: "pc".into(),
                                    applies_to_saves: false,
                                    applies_to_checks: false,
                                    melee_only: false,
                                });
                                state.draft_cond_name.clear();
                                state.draft_cond_to_hit.clear();
                                state.draft_cond_damage.clear();
                                state.draft_cond_ac = "0".into();
                                state.last_error = None;
                            } else {
                                state.last_error =
                                    Some("Invalid to-hit or damage formula on condition.".into());
                            }
                        }
                    }
                });
            });
    });
}

fn draw_extra_sources_card(
    ui: &mut egui::Ui,
    p: &Palette,
    _snapshot: &CombatSheetSnapshot,
    state: &mut CombatDashboardState,
) {
    card_frame(p).show(ui, |ui| {
        ui.label(
            RichText::new("BONUS DAMAGE MODIFIERS (OVERLAYS)")
                .small()
                .strong()
                .color(p.accent),
        );
        ui.add_space(6.0);

        if state.extra_sources.is_empty() {
            ui.label(
                RichText::new("Add situational damage (Hex, Hunter's Mark, Sneak Attack, Smite, Brutal Critical) to auto-include on rolls.")
                    .small()
                    .color(p.text_muted),
            );
        } else {
            let mut remove_idx = None;
            for (idx, src) in state.extra_sources.iter_mut().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut src.enabled, &src.name);
                    theme::status_pill(
                        ui,
                        &format!("{} {}", src.formula, src.damage_type),
                        p.text_primary,
                        p.panel_bg,
                    );
                    if src.condition != DamageCondition::Always {
                        theme::status_pill(
                            ui,
                            &src.condition.label(),
                            p.accent,
                            p.accent_soft,
                        );
                    }
                    if ui.small_button("×").clicked() {
                        remove_idx = Some(idx);
                    }
                });
            }
            if let Some(i) = remove_idx {
                state.extra_sources.remove(i);
            }
        }

        ui.add_space(6.0);
        egui::CollapsingHeader::new(RichText::new("+ Add damage modifier").small())
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_source_name)
                            .hint_text("Name (e.g. Hex, Smite)")
                            .desired_width(130.0),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut state.draft_source_formula)
                            .hint_text("1d6")
                            .desired_width(70.0),
                    );
                    egui::ComboBox::from_id_salt("draft_src_type")
                        .width(92.0)
                        .selected_text(&state.draft_source_type)
                        .show_ui(ui, |ui| {
                            for &t in DAMAGE_TYPES {
                                ui.selectable_value(
                                    &mut state.draft_source_type,
                                    t.to_string(),
                                    t,
                                );
                            }
                        });
                });
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("draft_src_crit")
                        .width(105.0)
                        .selected_text(state.draft_source_crit.label())
                        .show_ui(ui, |ui| {
                            for m in [
                                CritMode::DoubleDice,
                                CritMode::DoubleResult,
                                CritMode::NoDouble,
                            ] {
                                ui.selectable_value(&mut state.draft_source_crit, m, m.label());
                            }
                        });
                    egui::ComboBox::from_id_salt("draft_src_cond")
                        .width(95.0)
                        .selected_text(state.draft_source_cond.label())
                        .show_ui(ui, |ui| {
                            for c in [
                                DamageCondition::Always,
                                DamageCondition::Crit,
                                DamageCondition::NonCrit,
                            ] {
                                ui.selectable_value(&mut state.draft_source_cond, c, c.label());
                            }
                        });
                    if ui.small_button("Add").clicked() {
                        let name = state.draft_source_name.trim().to_string();
                        let formula = state.draft_source_formula.trim().to_string();
                        if !name.is_empty() && parse_formula(&formula).is_ok() {
                            let id = format!("src_{}", state.next_id);
                            state.next_id += 1;
                            state.extra_sources.push(ExtraDamageSource {
                                id,
                                name,
                                enabled: true,
                                formula,
                                damage_type: state.draft_source_type.clone(),
                                crit_mode: state.draft_source_crit,
                                condition: state.draft_source_cond,
                                attack_scope: String::new(),
                            });
                            state.draft_source_name.clear();
                            state.last_error = None;
                        } else {
                            state.last_error =
                                Some("Enter a modifier name and valid dice formula (e.g. 1d6).".into());
                        }
                    }
                });
            });
    });
}

fn draw_resources_and_slots_card(
    ui: &mut egui::Ui,
    p: &Palette,
    snapshot: &CombatSheetSnapshot,
    mutations: &mut Vec<SheetMutation>,
) {
    if snapshot.resources.is_empty() && snapshot.spell_slots.is_empty() {
        return;
    }
    card_frame(p).show(ui, |ui| {
        if !snapshot.resources.is_empty() {
            ui.label(
                RichText::new("LIMITED FEATURES & RESOURCES (SHEET)")
                    .small()
                    .strong()
                    .color(p.accent),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for r in &snapshot.resources {
                    let used = parse_signed_int(&r.used).unwrap_or(0);
                    let max = parse_signed_int(&r.max).unwrap_or(0);
                    sub_card_frame(p).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&r.name).strong());
                                let sub = if r.max.trim().is_empty() {
                                    format!("Used: {used}")
                                } else {
                                    format!("{} · {used}/{}", r.recovery.trim(), r.max.trim())
                                };
                                ui.label(RichText::new(sub).small().color(p.text_muted));
                            });
                            if ui.small_button("−").clicked() {
                                mutations.push(SheetMutation::AdjustNumericField {
                                    field: r.used_field.clone(),
                                    delta: -1,
                                    min: 0,
                                    max_field: None,
                                    blank_default_from_field: None,
                                });
                            }
                            if ui
                                .add_enabled(
                                    max == 0 || used < max,
                                    egui::Button::new("+ Use").small(),
                                )
                                .clicked()
                            {
                                mutations.push(SheetMutation::AdjustNumericField {
                                    field: r.used_field.clone(),
                                    delta: 1,
                                    min: 0,
                                    max_field: Some(format!("Limited Feature Max Usages {}", r.id)),
                                    blank_default_from_field: None,
                                });
                            }
                        });
                    });
                }
            });
        }

        if !snapshot.spell_slots.is_empty() {
            if !snapshot.resources.is_empty() {
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
            }
            ui.label(
                RichText::new("SPELL SLOTS (SHEET)")
                    .small()
                    .strong()
                    .color(p.accent),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for sl in &snapshot.spell_slots {
                    sub_card_frame(p).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{} ({}/{})", sl.label, sl.used, sl.total))
                                    .strong()
                                    .small(),
                            );
                            for (idx, b) in sl.boxes.iter().enumerate() {
                                let txt = if b.checked { "•" } else { "○" };
                                if ui
                                    .selectable_label(b.checked, format!("{txt}{}", idx + 1))
                                    .on_hover_text(&b.field)
                                    .clicked()
                                {
                                    mutations.push(SheetMutation::ActivateField {
                                        field: b.field.clone(),
                                        widget_index: b.widget_index,
                                    });
                                }
                            }
                        });
                    });
                }
            });
        }
    });
}

fn draw_history_card(
    ui: &mut egui::Ui,
    p: &Palette,
    state: &mut CombatDashboardState,
    mutations: &mut Vec<SheetMutation>,
) {
    card_frame(p).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("ROLL HISTORY")
                    .small()
                    .strong()
                    .color(p.accent),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("Close").clicked() {
                    state.history_open = false;
                }
                if !state.history.is_empty() && ui.small_button("Clear").clicked() {
                    state.history.clear();
                }
            });
        });
        ui.add_space(4.0);
        if state.history.is_empty() {
            ui.label(RichText::new("No rolls yet.").small().color(p.text_muted));
        } else {
            egui::ScrollArea::vertical()
                .max_height(180.0)
                .show(ui, |ui| {
                    for h in &state.history {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(&h.label).strong().small());
                            theme::status_pill(ui, &h.headline, p.accent, p.accent_soft);
                            if ui.small_button("Copy").clicked() {
                                mutations.push(SheetMutation::CopyText {
                                    text: h.breakdown.clone(),
                                });
                            }
                        });
                        ui.label(
                            RichText::new(&h.breakdown)
                                .small()
                                .monospace()
                                .color(p.text_secondary),
                        );
                        ui.separator();
                    }
                });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::SheetAbility;
    use crate::ui::ThemeMode;

    #[test]
    fn all_ability_buttons_fit_with_and_without_sidebar() {
        let snapshot = CombatSheetSnapshot {
            name: "A character with a long name for a tiled desktop".into(),
            abilities: ["STR", "DEX", "CON", "INT", "WIS", "CHA"]
                .map(|label| SheetAbility {
                    label: label.into(),
                    score: "18".into(),
                    modifier: "+4".into(),
                    save_mod: "+10".into(),
                    save_prof: true,
                    ..Default::default()
                })
                .into(),
            ..Default::default()
        };
        for width in [410., 560., 890., 1320.] {
            let ctx = egui::Context::default();
            let p = theme::apply(&ctx, ThemeMode::Dark);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 2400.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        draw_combat_dashboard(
                            ctx,
                            ui,
                            &p,
                            &snapshot,
                            &mut CombatDashboardState::default(),
                            &mut vec![],
                        );
                    });
                },
            );
            let mut count = 0;
            for shape in output.shapes {
                if let egui::Shape::Text(text) = shape.shape {
                    if text.galley.text().starts_with("Check ")
                        || text.galley.text().starts_with("Save ")
                    {
                        let rect = text.visual_bounding_rect();
                        assert!(
                            !text.galley.text().contains('\u{25CF}'),
                            "unsupported U+25CF black circle in proportional combat text: {}",
                            text.galley.text()
                        );
                        assert!(
                            rect.left() >= 0. && rect.right() <= width,
                            "{width}: {rect:?}"
                        );
                        count += 1;
                    }
                }
            }
            assert_eq!(count, 12, "width {width}");
        }
    }
}
