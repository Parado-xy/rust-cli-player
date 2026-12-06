//! Equalizer panel and searchable preset browser rendering.

use super::render_list_scrollbar;
use crate::{
    eq,
    hitmap::{Click, HitMap},
    App,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph},
    Frame,
};

impl App {
    pub(super) fn draw_right_panel(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let eq_name = self.eq_preset_name().unwrap_or(s.off);
        let eq_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(if self.eq_preset.is_some() {
                self.theme.accent
            } else {
                self.theme.border_muted
            })
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            )
            .title(Line::from(" EQUALIZER ").fg(self.theme.teal).bold())
            .title(
                Line::from(format!(" {eq_name} "))
                    .fg(self.theme.accent)
                    .right_aligned(),
            );
        let eq_in = eq_block.inner(area);
        f.render_widget(eq_block, area);
        if eq_in.height < 8 || eq_in.width < 24 {
            return;
        }

        // Extract 10 band gains in dB for the visual bar graph
        let gains: [f32; 10] = match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => eq::PRESETS[i].gains_db,
            Some(_) => {
                let mut g = [0.0_f32; 10];
                if let Some((_, p)) = &self.custom_eq {
                    for (slot, band) in g.iter_mut().zip(p.bands.iter()) {
                        *slot = band.gain_db;
                    }
                }
                g
            }
            None => [0.0_f32; 10],
        };

        let mode_lbl = match self.eq_preset {
            Some(i) if i < eq::PRESETS.len() => "Graphic 10-band",
            Some(_) => {
                if self.custom_eq.as_ref().is_some_and(|(_, p)| p.parametric) {
                    "Parametric"
                } else {
                    "Graphic"
                }
            }
            None => "Bypass",
        };

        const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let is_playing = self.pb.current().is_some() && !self.pb.is_paused();
        let spec = self.pb.spectrum();
        let bar_rows = (eq_in.height.saturating_sub(7) as usize).clamp(5, 10);
        let mut eq_lines: Vec<Line> = Vec::with_capacity(bar_rows + 7);
        eq_lines.push(Line::from(vec![
            Span::styled(" Mode   ", Style::new().fg(self.theme.text_muted)),
            Span::styled(mode_lbl, Style::new().fg(self.theme.text_primary).bold()),
        ]));
        eq_lines.push(Line::from(""));

        for row in (0..bar_rows).rev() {
            let mut spans = vec![Span::raw(" ")];
            for (bi, &db) in gains.iter().enumerate() {
                let norm = if is_playing {
                    let curve_bias = ((db + 6.0) / 12.0).clamp(0.0, 1.0);
                    (spec[bi] * 0.85 + curve_bias * 0.25).clamp(0.05, 1.0)
                } else {
                    ((db + 6.0) / 12.0).clamp(0.0, 1.0)
                };
                let total_eighths = (norm * (bar_rows * 8) as f32).round() as usize;
                let row_base = row * 8;
                let fill = total_eighths.saturating_sub(row_base).min(8);
                let ch = BLOCKS[fill];
                let col = if is_playing {
                    if row + 1 == bar_rows {
                        self.theme.emerald
                    } else if db > 0.25 {
                        self.theme.teal
                    } else if db < -0.25 {
                        self.theme.accent
                    } else {
                        self.theme.teal
                    }
                } else if self.eq_preset.is_none() {
                    self.theme.border_muted
                } else if db > 0.25 {
                    self.theme.teal
                } else if db < -0.25 {
                    self.theme.accent
                } else {
                    self.theme.text_muted
                };
                spans.push(Span::styled(format!("{ch}{ch}"), Style::new().fg(col)));
                spans.push(Span::raw(" "));
            }
            eq_lines.push(Line::from(spans));
        }
        eq_lines.push(Line::from(Span::styled(
            " 31 62 12 25 50 1K 2K 4K 8K 16",
            Style::new().fg(self.theme.text_muted),
        )));
        eq_lines.push(Line::from(""));
        eq_lines.push(Line::from(vec![
            Span::styled(" Preamp ", Style::new().fg(self.theme.text_muted)),
            Span::styled(
                format!("{:+.1} dB", self.eq_preamp_db),
                Style::new().fg(self.theme.teal).bold(),
            ),
            Span::styled("  [ / ]", Style::new().fg(self.theme.text_muted)),
        ]));
        eq_lines.push(Line::from(""));
        let lmt_pill = if self.eq_limiter {
            Span::styled(
                " [L] LMT ON ",
                Style::new()
                    .fg(self.theme.bg_base)
                    .bg(self.theme.emerald)
                    .bold(),
            )
        } else {
            Span::styled(
                " [L] LMT OFF ",
                Style::new()
                    .fg(self.theme.text_muted)
                    .bg(self.theme.bg_highlight),
            )
        };
        let btn_line_idx = eq_lines.len() as u16;
        eq_lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                " [P] Presets ",
                Style::new()
                    .fg(self.theme.text_primary)
                    .bg(self.theme.bg_highlight),
            ),
            Span::raw(" "),
            lmt_pill,
        ]));
        f.render_widget(Paragraph::new(eq_lines), eq_in);

        let btn_y = eq_in.y + btn_line_idx;
        if btn_y < eq_in.y + eq_in.height {
            hits.buttons.push((
                Rect {
                    x: eq_in.x + 1,
                    y: btn_y,
                    width: 13,
                    height: 1,
                },
                Click::OpenEqPresets,
            ));
            hits.buttons.push((
                Rect {
                    x: eq_in.x + 15,
                    y: btn_y,
                    width: 13,
                    height: 1,
                },
                Click::ToggleLimiter,
            ));
        }
    }

    pub(super) fn draw_eq_browser(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let t = self.theme;
        let Some(b) = self.eq_browser.as_mut() else {
            return;
        };
        let w = 82.min(area.width.saturating_sub(2)).max(40.min(area.width));
        let h = area.height.saturating_sub(4).clamp(10, 26).min(area.height);
        let r = Rect {
            x: area.x + (area.width.saturating_sub(w)) / 2,
            y: area.y + (area.height.saturating_sub(h)) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        let title = format!(" EQ Presets ({}) ", b.total_catalog_count());
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(t.accent)
            .style(Style::new().bg(t.bg_surface).fg(t.text_primary))
            .title(Line::from(title).fg(t.teal).bold())
            .title_bottom(
                Line::from(" Type to search · Hover/↑↓ preview · Enter apply · Esc cancel ")
                    .fg(t.text_muted),
            );
        hits.eq_presets_modal = r;
        let inner = block.inner(r);
        f.render_widget(block, r);
        if inner.height < 4 {
            return;
        }
        let [search_r, _, list_r] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);

        let search_line = if b.query.is_empty() {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(t.teal).bold()),
                Span::styled(
                    "Search headphones or preset (e.g. Sony, Sennheiser, PA-CEQ, Bass)…",
                    Style::new().fg(t.text_muted),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(t.teal).bold()),
                Span::styled(b.query.clone(), Style::new().fg(t.text_primary).bold()),
                Span::styled("▏", Style::new().fg(t.teal)),
                Span::styled(
                    format!("  ({} shown)", b.results.len()),
                    Style::new().fg(t.text_muted),
                ),
            ])
        };
        f.render_widget(Paragraph::new(search_line), search_r);

        hits.eq_presets_open = true;
        hits.eq_presets_list = list_r;
        let inner_w = list_r.width as usize;
        let items: Vec<ListItem> = b
            .results
            .iter()
            .map(|item| {
                let mode = if item.preset.parametric {
                    "PARAM"
                } else {
                    "GRAPH"
                };
                let mode_col = if item.preset.parametric {
                    t.accent
                } else {
                    t.teal
                };
                let right = format!(" {} ({}b) ", mode, item.preset.bands.len());
                let room = inner_w.saturating_sub(right.len() + 2);
                let mut name: String = item.name.chars().take(room).collect();
                if item.name.chars().count() > room && room > 1 {
                    name.pop();
                    name.push('…');
                }
                let pad = room.saturating_sub(name.chars().count());
                ListItem::new(Line::from(vec![
                    Span::raw(" "),
                    Span::styled(name, Style::new().fg(t.text_primary)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(right, Style::new().fg(mode_col).bold()),
                ]))
            })
            .collect();
        f.render_stateful_widget(
            List::new(items)
                .style(Style::new().bg(t.bg_surface).fg(t.text_primary))
                .highlight_style(
                    Style::new()
                        .bg(t.bg_highlight)
                        .fg(t.text_primary)
                        .add_modifier(Modifier::BOLD),
                ),
            list_r,
            &mut b.state,
        );
        hits.eq_presets_offset = b.state.offset();
        let total = b.results.len();
        let offset = b.state.offset();
        render_list_scrollbar(f, r, list_r, total, offset, t.accent, t);
    }
}
