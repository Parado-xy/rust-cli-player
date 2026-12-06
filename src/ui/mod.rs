//! Terminal UI layout and panel rendering.

mod eq;

use crate::{
    hitmap::{Click, HitMap},
    i18n::{char_width, display_width},
    library::View,
    playback,
    theme::Theme,
    App, Focus,
};
use ratatui::{
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Scrollbar,
        ScrollbarOrientation, ScrollbarState,
    },
    Frame,
};
use std::time::Duration;

pub(super) fn render_list_scrollbar(
    f: &mut Frame,
    block_area: Rect,
    list_area: Rect,
    total: usize,
    offset: usize,
    border_color: Color,
    theme: Theme,
) {
    let visible = list_area.height as usize;
    if visible == 0 || total <= visible || block_area.width < 2 {
        return;
    }
    let sb_area = Rect {
        x: block_area.x + block_area.width - 1,
        y: list_area.y,
        width: 1,
        height: list_area.height,
    };
    let max_offset = total - visible;
    let mut sb_state = ScrollbarState::new(max_offset + 1)
        .viewport_content_length(visible)
        .position(offset.min(max_offset));
    let sb = Scrollbar::new(ScrollbarOrientation::VerticalRight)
        .begin_symbol(None)
        .end_symbol(None)
        .track_symbol(Some("│"))
        .thumb_symbol("┃")
        .track_style(Style::new().fg(border_color).bg(theme.bg_surface))
        .thumb_style(Style::new().fg(theme.teal).bg(theme.bg_surface));
    f.render_stateful_widget(sb, sb_area, &mut sb_state);
}

impl App {
    pub(crate) fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        let mut hits = HitMap::default();

        // Fill full screen with deep dark canvas so it looks modern even in light terminals.
        f.render_widget(
            Block::default().style(
                Style::new()
                    .bg(self.theme.bg_base)
                    .fg(self.theme.text_primary),
            ),
            area,
        );

        let outer = if area.width >= 90 && area.height >= 16 {
            Rect {
                x: area.x + 1,
                y: area.y,
                width: area.width.saturating_sub(2),
                height: area.height,
            }
        } else {
            area
        };

        let [body, dock, footer] = Layout::vertical([
            Constraint::Min(8),
            Constraint::Length(4),
            Constraint::Length(1),
        ])
        .areas(outer);

        let show_sidebar = outer.width >= 76;
        let show_right = outer.width >= 108;

        let center_area = if show_sidebar && show_right {
            let [left, _, center, _, right] = Layout::horizontal([
                Constraint::Length(24),
                Constraint::Length(1),
                Constraint::Min(40),
                Constraint::Length(1),
                Constraint::Length(32),
            ])
            .areas(body);
            self.draw_sidebar(f, &mut hits, left);
            self.draw_right_panel(f, &mut hits, right);
            center
        } else if show_sidebar {
            let [left, _, center] = Layout::horizontal([
                Constraint::Length(22),
                Constraint::Length(1),
                Constraint::Min(40),
            ])
            .areas(body);
            self.draw_sidebar(f, &mut hits, left);
            center
        } else {
            body
        };

        let [search, main] =
            Layout::vertical([Constraint::Length(3), Constraint::Min(5)]).areas(center_area);

        self.draw_search(f, &mut hits, search);
        if self.is_slash_mode() {
            self.draw_commands(f, &mut hits, main);
        } else if self.lib.view == View::Settings {
            self.draw_settings(f, &mut hits, main);
        } else {
            self.draw_list(f, &mut hits, main);
        }

        self.draw_now_playing(f, &mut hits, dock);
        self.draw_footer(f, &mut hits, footer);

        if self.show_help {
            self.draw_help(f, area);
        }
        if self.eq_browser.is_some() {
            self.draw_eq_browser(f, &mut hits, area);
        }
        if self.picker.is_some() {
            self.draw_picker(f, &mut hits, area);
        }
        self.hits = hits;
    }

    fn draw_sidebar(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.border_muted)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            );
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 4 || inner.width < 10 {
            return;
        }

        let [brand_r, _, nav_r] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Length(1),
            Constraint::Min(5),
        ])
        .areas(inner);

        // Brand header
        let brand = vec![
            Line::from(vec![
                Span::styled(" ♪ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled("MUSICBOX", Style::new().fg(self.theme.text_primary).bold()),
            ]),
            Line::from(Span::styled(
                format!("   v{}", env!("CARGO_PKG_VERSION")),
                Style::new().fg(self.theme.text_muted),
            )),
        ];
        f.render_widget(Paragraph::new(brand), brand_r);

        // Uniform 1-cell icons so every label starts on the exact same column.
        let nav_items: [(&str, &str, Option<usize>, bool, Click); 6] = [
            (
                "♪",
                s.view_library,
                Some(self.lib.songs.len()),
                self.lib.view == View::Library
                    && !self.is_slash_mode()
                    && self.eq_browser.is_none(),
                Click::NavLibrary,
            ),
            (
                "★",
                s.view_favorites,
                Some(self.lib.favorites.len()),
                self.lib.view == View::Favorites,
                Click::NavFavorites,
            ),
            (
                "↺",
                s.view_history,
                Some(self.lib.history.len()),
                self.lib.view == View::History,
                Click::NavHistory,
            ),
            (
                "≈",
                "Presets EQ",
                None,
                self.eq_browser.is_some(),
                Click::OpenEqPresets,
            ),
            (
                "≡",
                s.settings_title,
                None,
                self.lib.view == View::Settings,
                Click::NavSettings,
            ),
            ("▸", s.set_folder, None, false, Click::NavFolder),
        ];

        let w = nav_r.width as usize;
        for (idx, (icon, raw_label, count, active, click)) in nav_items.into_iter().enumerate() {
            let y = nav_r.y + idx as u16;
            if y >= nav_r.y + nav_r.height {
                break;
            }
            let row_rect = Rect {
                x: nav_r.x,
                y,
                width: nav_r.width,
                height: 1,
            };
            hits.buttons.push((row_rect, click));

            let cnt_str = count.map(|n| format!("{n}")).unwrap_or_default();
            // Fixed prefix: "▎ ♪ " = 4 cells, suffix: " {cnt} " = cnt_str.len() + 2
            let max_lbl = w.saturating_sub(4 + cnt_str.len() + 2);
            let mut label = String::new();
            let mut lbl_w = 0usize;
            for ch in raw_label.chars() {
                let cw = char_width(ch);
                if lbl_w + cw > max_lbl {
                    if max_lbl > 1 {
                        label.pop();
                        label.push('…');
                    }
                    break;
                }
                label.push(ch);
                lbl_w += cw;
            }
            let actual_lbl_w = display_width(&label);
            let pad = w.saturating_sub(4 + actual_lbl_w + cnt_str.len() + 1);
            let prefix = if active { "▎" } else { " " };

            let line = if active {
                Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::new()
                            .fg(self.theme.teal)
                            .bg(self.theme.bg_highlight)
                            .bold(),
                    ),
                    Span::styled(
                        format!(" {icon} "),
                        Style::new()
                            .fg(self.theme.teal)
                            .bg(self.theme.bg_highlight)
                            .bold(),
                    ),
                    Span::styled(
                        label,
                        Style::new()
                            .fg(self.theme.text_primary)
                            .bg(self.theme.bg_highlight)
                            .bold(),
                    ),
                    Span::styled(" ".repeat(pad), Style::new().bg(self.theme.bg_highlight)),
                    Span::styled(
                        format!("{cnt_str} "),
                        Style::new().fg(self.theme.teal).bg(self.theme.bg_highlight),
                    ),
                ])
            } else {
                Line::from(vec![
                    Span::raw(prefix),
                    Span::styled(format!(" {icon} "), Style::new().fg(self.theme.text_muted)),
                    Span::styled(label, Style::new().fg(self.theme.text_primary)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(
                        format!("{cnt_str} "),
                        Style::new().fg(self.theme.text_muted),
                    ),
                ])
            };
            f.render_widget(Paragraph::new(line), row_rect);
        }
    }

    fn draw_search(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let active = self.focus == Focus::Search;
        let border = if active {
            self.theme.teal
        } else {
            self.theme.border_muted
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            );
        let inner = block.inner(area);
        f.render_widget(block, area);

        let (hint, click) = if !self.query.is_empty() || self.lib.view != View::Library {
            (s.btn_clear, Click::ClearSearch)
        } else {
            (s.btn_commands, Click::OpenCommands)
        };
        let hw = display_width(hint) as u16;
        let left_w = inner.width.saturating_sub(hw + 1);
        let left_r = Rect {
            width: left_w,
            ..inner
        };
        let right_r = Rect {
            x: inner.x + left_w + 1,
            width: hw.min(inner.width),
            ..inner
        };
        hits.buttons.push((right_r, click));
        hits.buttons.push((left_r, Click::Search));

        let body = if self.query.is_empty() && !active {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled(s.search_placeholder, Style::new().fg(self.theme.text_muted)),
            ])
        } else {
            Line::from(vec![
                Span::styled(" ⌕ ", Style::new().fg(self.theme.teal).bold()),
                Span::styled(self.query.clone(), Style::new().fg(self.theme.text_primary)),
                if active {
                    Span::styled("▏", Style::new().fg(self.theme.teal))
                } else {
                    Span::raw("")
                },
            ])
        };
        f.render_widget(Paragraph::new(body), left_r);
        f.render_widget(
            Paragraph::new(Span::styled(hint, Style::new().fg(self.theme.teal).bold())),
            right_r,
        );
    }

    fn draw_commands(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            )
            .title(Line::from(" COMMANDS ").fg(self.theme.accent).bold());
        hits.commands = block.inner(area);

        let cmds = self.matching_commands();
        let items: Vec<ListItem> = cmds
            .iter()
            .map(|c| {
                let tag = format!("[{}]", (c.tag)(s));
                let tag_pad = 12usize.saturating_sub(display_width(&tag));
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!(" {tag}{}", " ".repeat(tag_pad)),
                        Style::new().fg(c.color).bold(),
                    ),
                    Span::styled(
                        format!("{:<12} ", c.name),
                        Style::new().fg(self.theme.text_primary).bold(),
                    ),
                    Span::styled((c.desc)(s), Style::new().fg(self.theme.text_muted)),
                ]))
            })
            .collect();
        let total = cmds.len();
        f.render_stateful_widget(
            List::new(items).block(block).highlight_style(
                Style::new()
                    .bg(self.theme.bg_highlight)
                    .fg(self.theme.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            area,
            &mut self.palette.state,
        );
        hits.commands_offset = self.palette.state.offset();
        render_list_scrollbar(
            f,
            area,
            hits.commands,
            total,
            hits.commands_offset,
            self.theme.accent,
            self.theme,
        );
    }

    fn draw_list(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let title = match self.lib.view {
            View::Library => s.view_library,
            View::Favorites => s.view_favorites,
            View::History => s.view_history,
            View::Settings => s.settings_title,
        };
        let count = format!(" {} ", self.lib.visible.len());
        let border = if self.focus == Focus::Main {
            self.theme.border_muted
        } else {
            self.theme.border_dim
        };
        let mut block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(border)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            )
            .title(
                Line::from(format!(" {title} "))
                    .fg(self.theme.text_primary)
                    .bold(),
            )
            .title(Line::from(count).fg(self.theme.teal).bold().right_aligned());
        if self.lib.view != View::Library {
            block = block.title_bottom(
                Line::from(format!(" {} ", s.list_back_hint))
                    .fg(self.theme.text_muted)
                    .right_aligned(),
            );
        }
        let inner = block.inner(area);
        f.render_widget(block, area);

        if self.lib.visible.is_empty() {
            let msg = match self.lib.view {
                View::Favorites => s.empty_favorites,
                View::History => s.empty_history,
                _ if self.lib.songs.is_empty() => s.empty_folder,
                _ => s.empty_search,
            };
            f.render_widget(
                Paragraph::new(Span::styled(msg, Style::new().fg(self.theme.text_muted)))
                    .alignment(Alignment::Center),
                inner,
            );
            hits.list = inner;
            return;
        }

        // Table header row (# | Title | Format)
        let [hdr_r, list_r] = if inner.height >= 3 {
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner)
        } else {
            [Rect::default(), inner]
        };
        hits.list = list_r;

        let inner_w = list_r.width as usize;
        if hdr_r.height == 1 {
            let hdr_pad = inner_w.saturating_sub(14);
            let hdr = Line::from(vec![
                Span::styled("  #   ", Style::new().fg(self.theme.text_muted)),
                Span::styled("TITLE", Style::new().fg(self.theme.text_muted)),
                Span::raw(" ".repeat(hdr_pad)),
                Span::styled("FMT ", Style::new().fg(self.theme.text_muted)),
            ]);
            f.render_widget(Paragraph::new(hdr), hdr_r);
        }

        let selected_idx = self.lib.list_state.selected();
        let spec = self.pb.spectrum();
        let paused = self.pb.is_paused();
        const MINI3: [&str; 8] = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
        let live_eq_icon: String = if paused {
            "❚❚ ".into()
        } else {
            format!(
                "{}{}{} ",
                MINI3[(spec[1] * 7.0).round().clamp(0.0, 7.0) as usize],
                MINI3[(spec[4] * 7.0).round().clamp(0.0, 7.0) as usize],
                MINI3[(spec[7] * 7.0).round().clamp(0.0, 7.0) as usize],
            )
        };
        let items: Vec<ListItem> = self
            .lib
            .visible
            .iter()
            .enumerate()
            .map(|(row_idx, &i)| {
                let song = &self.lib.songs[i];
                let playing = self.pb.current() == Some(i);
                let fav = self.lib.favorites.contains(&song.path);
                let is_sel = selected_idx == Some(row_idx);

                let bar = if is_sel {
                    Span::styled("▎", Style::new().fg(self.theme.accent).bold())
                } else {
                    Span::raw(" ")
                };
                let num = if playing {
                    Span::styled(
                        live_eq_icon.clone(),
                        Style::new().fg(self.theme.emerald).bold(),
                    )
                } else {
                    Span::styled(
                        format!("{:>3} ", row_idx + 1),
                        Style::new().fg(self.theme.text_muted),
                    )
                };
                let star = if fav {
                    Span::styled("★ ", Style::new().fg(self.theme.amber))
                } else {
                    Span::raw("  ")
                };
                let tag = format!(" {} ", song.ext);
                let tag_col = match song.ext.as_str() {
                    "FLAC" => self.theme.teal,
                    "WAV" => self.theme.emerald,
                    _ => self.theme.accent,
                };
                let room = inner_w.saturating_sub(1 + 4 + 2 + tag.len() + 1);
                let mut name: String = song.title.chars().take(room).collect();
                if song.title.chars().count() > room && room > 1 {
                    name.pop();
                    name.push('…');
                }
                let pad = room.saturating_sub(name.chars().count());
                let title_style = if playing {
                    Style::new().fg(self.theme.emerald).bold()
                } else if is_sel {
                    Style::new().fg(self.theme.text_primary).bold()
                } else {
                    Style::new().fg(self.theme.text_primary)
                };
                ListItem::new(Line::from(vec![
                    bar,
                    num,
                    Span::styled(name, title_style),
                    Span::raw(" ".repeat(pad + 1)),
                    star,
                    Span::styled(tag, Style::new().fg(tag_col).bold()),
                ]))
            })
            .collect();

        f.render_stateful_widget(
            List::new(items).highlight_style(
                Style::new()
                    .bg(self.theme.bg_highlight)
                    .fg(self.theme.text_primary)
                    .add_modifier(Modifier::BOLD),
            ),
            list_r,
            &mut self.lib.list_state,
        );
        hits.list_offset = self.lib.list_state.offset();
        render_list_scrollbar(
            f,
            area,
            list_r,
            self.lib.visible.len(),
            hits.list_offset,
            border,
            self.theme,
        );
    }

    fn draw_settings(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            )
            .title(
                Line::from(format!(" {} ", s.settings_title))
                    .fg(self.theme.accent)
                    .bold(),
            )
            .title_bottom(
                Line::from(format!(" {} ", s.settings_hint))
                    .fg(self.theme.text_muted)
                    .right_aligned(),
            );
        let inner = block.inner(area);
        f.render_widget(block, area);

        let [tabs_r, _, rows_r] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(inner);

        // Tabs
        let t0 = if self.settings.tab == 0 {
            Span::styled(
                s.tab_playback,
                Style::new().fg(self.theme.teal).bold().underlined(),
            )
        } else {
            Span::styled(s.tab_playback, Style::new().dark_gray())
        };
        let t1 = if self.settings.tab == 1 {
            Span::styled(
                s.tab_library,
                Style::new().fg(self.theme.teal).bold().underlined(),
            )
        } else {
            Span::styled(s.tab_library, Style::new().dark_gray())
        };
        let t0_w = display_width(s.tab_playback) as u16;
        let t1_w = display_width(s.tab_library) as u16;
        let back = Span::styled(s.btn_back, Style::new().fg(self.theme.teal));
        hits.buttons.push((
            Rect {
                x: tabs_r.x + 1,
                y: tabs_r.y,
                width: t0_w,
                height: 1,
            },
            Click::SettingsTab(0),
        ));
        hits.buttons.push((
            Rect {
                x: tabs_r.x + 1 + t0_w + 2,
                y: tabs_r.y,
                width: t1_w,
                height: 1,
            },
            Click::SettingsTab(1),
        ));
        let bw = display_width(s.btn_back) as u16;
        let br = Rect {
            x: tabs_r.x + tabs_r.width.saturating_sub(bw + 1),
            y: tabs_r.y,
            width: bw,
            height: 1,
        };
        hits.buttons.push((br, Click::BackToLibrary));
        f.render_widget(
            Paragraph::new(Line::from(vec![Span::raw(" "), t0, Span::raw("  "), t1])),
            tabs_r,
        );
        f.render_widget(Paragraph::new(back), br);

        let dir_str = self
            .dir
            .as_ref()
            .map(|d| d.to_string_lossy().to_string())
            .unwrap_or_else(|| s.none.into());
        let rows: Vec<(&str, String)> = if self.settings.tab == 0 {
            vec![
                (s.set_repeat, self.pb.repeat.label(s).into()),
                (
                    s.set_shuffle,
                    if self.pb.shuffle { s.on } else { s.off }.into(),
                ),
                (
                    s.set_volume,
                    format!("{}%", (self.pb.volume() * 100.0).round() as u32),
                ),
                (s.set_language, format!("‹ {} ›", self.lang.display_name())),
                (s.set_theme, format!("‹ {} ›", self.theme_mode.key())),
                (
                    s.set_equalizer,
                    self.eq_preset_name().unwrap_or(s.off).into(),
                ),
                (
                    s.set_eq_limiter,
                    if self.eq_limiter { s.on } else { s.off }.into(),
                ),
                (s.set_eq_preamp, format!("{:+.1} dB", self.eq_preamp_db)),
            ]
        } else {
            vec![
                (s.set_folder, dir_str),
                (
                    s.set_clear_hist,
                    format!("{} {}", self.lib.history.len(), s.tracks_suffix),
                ),
                (
                    s.set_clear_fav,
                    format!("{} {}", self.lib.favorites.len(), s.tracks_suffix),
                ),
            ]
        };

        hits.settings_rows = rows_r;
        let w = rows_r.width as usize;
        let lines: Vec<Line> = rows
            .into_iter()
            .enumerate()
            .map(|(idx, (k, v))| {
                let sel = idx == self.settings.row;
                let kw = display_width(k);
                let max_v = w.saturating_sub(kw + 4);
                let val: String = if display_width(&v) > max_v && max_v > 1 {
                    let mut acc = 0usize;
                    let mut tail: Vec<char> = vec![];
                    for c in v.chars().rev() {
                        let cw = char_width(c);
                        if acc + cw > max_v - 1 {
                            break;
                        }
                        acc += cw;
                        tail.push(c);
                    }
                    format!("…{}", tail.into_iter().rev().collect::<String>())
                } else {
                    v
                };
                let pad = w.saturating_sub(kw + display_width(&val) + 2);
                if sel {
                    Line::from(vec![
                        Span::styled(
                            format!(" {k}"),
                            Style::new().bg(self.theme.accent).fg(Color::White).bold(),
                        ),
                        Span::styled(" ".repeat(pad), Style::new().bg(self.theme.accent)),
                        Span::styled(
                            format!("{val} "),
                            Style::new().bg(self.theme.accent).fg(Color::White).bold(),
                        ),
                    ])
                } else {
                    Line::from(vec![
                        Span::raw(format!(" {k}")),
                        Span::raw(" ".repeat(pad)),
                        Span::styled(format!("{val} "), Style::new().fg(self.theme.teal).bold()),
                    ])
                }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), rows_r);
    }

    fn draw_now_playing(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.border_muted)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            );
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height < 2 || inner.width < 20 {
            return;
        }

        if let Some(msg) = &self.message {
            let text = msg.text(self.lang.strings());
            f.render_widget(Paragraph::new(text.red()), inner);
            return;
        }

        let [left_c, center_c, right_c] = Layout::horizontal([
            Constraint::Percentage(28),
            Constraint::Percentage(46),
            Constraint::Percentage(26),
        ])
        .areas(inner);

        // ── Left: Track info ──
        if let Some(i) = self.pb.current() {
            let song = &self.lib.songs[i];
            let playing = !self.pb.is_paused();
            let max_t = left_c.width.saturating_sub(4) as usize;
            let mut title: String = song.title.chars().take(max_t).collect();
            if song.title.chars().count() > max_t && max_t > 2 {
                title.pop();
                title.push('…');
            }
            let info = vec![
                Line::from(vec![
                    Span::styled(
                        if playing { " ♪ " } else { " ❚❚ " },
                        Style::new()
                            .fg(if playing {
                                self.theme.emerald
                            } else {
                                self.theme.amber
                            })
                            .bold(),
                    ),
                    Span::styled(title, Style::new().fg(self.theme.text_primary).bold()),
                ]),
                Line::from(vec![
                    Span::styled(
                        format!("   {} ", song.ext),
                        Style::new().fg(self.theme.teal),
                    ),
                    Span::styled(
                        if playing { "• Playing" } else { "• Paused" },
                        Style::new().fg(self.theme.text_muted),
                    ),
                ]),
            ];
            f.render_widget(Paragraph::new(info), left_c);
        } else {
            let idle = vec![
                Line::from(Span::styled(
                    " ♪ MusicBox",
                    Style::new().fg(self.theme.text_muted).bold(),
                )),
                Line::from(Span::styled(
                    "   Ready",
                    Style::new().fg(self.theme.border_muted),
                )),
            ];
            f.render_widget(Paragraph::new(idle), left_c);
        }

        // ── Center: Transport controls + sleek thin scrubber ──
        let [ctrl_r, scrub_r] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(center_c);
        let playing = self.pb.current().is_some() && !self.pb.is_paused();
        let fav = self
            .pb
            .current()
            .is_some_and(|i| self.lib.favorites.contains(&self.lib.songs[i].path));
        let shuf_col = if self.pb.shuffle {
            self.theme.teal
        } else {
            self.theme.text_muted
        };
        let rep_col = match self.pb.repeat {
            playback::Repeat::Off => self.theme.text_muted,
            _ => self.theme.teal,
        };
        let rep_lbl = match self.pb.repeat {
            playback::Repeat::One => "↻1",
            _ => "↻ ",
        };

        let controls: [(&str, Click, Color, u16); 6] = [
            ("⇄", Click::ToggleShuffle, shuf_col, 1),
            ("|◀", Click::Prev, self.theme.text_primary, 2),
            (
                if playing { " ❚❚ " } else { " ▶  " },
                Click::PlayPause,
                if playing {
                    self.theme.emerald
                } else {
                    self.theme.teal
                },
                4,
            ),
            ("▶|", Click::Next, self.theme.text_primary, 2),
            (
                rep_lbl.trim_end(),
                Click::CycleRepeat,
                rep_col,
                rep_lbl.trim_end().chars().count() as u16,
            ),
            (
                if fav { "★" } else { "☆" },
                Click::StarCurrent,
                if fav {
                    self.theme.amber
                } else {
                    self.theme.text_muted
                },
                1,
            ),
        ];
        let total_ctrl_w: u16 = controls
            .iter()
            .map(|(_, _, _, w)| w + 2)
            .sum::<u16>()
            .saturating_sub(2);
        let mut cx = ctrl_r.x + ctrl_r.width.saturating_sub(total_ctrl_w) / 2;
        let mut ctrl_spans = vec![];
        for (idx, (lbl, click, col, w)) in controls.into_iter().enumerate() {
            hits.buttons.push((
                Rect {
                    x: cx,
                    y: ctrl_r.y,
                    width: w,
                    height: 1,
                },
                click,
            ));
            let st = if idx == 2 {
                Style::new().bg(col).fg(self.theme.bg_base).bold()
            } else {
                Style::new().fg(col).bold()
            };
            ctrl_spans.push(Span::styled(lbl, st));
            if idx + 1 < 6 {
                ctrl_spans.push(Span::raw("  "));
            }
            cx += w + 2;
        }
        let ctrl_start = ctrl_r.x + ctrl_r.width.saturating_sub(total_ctrl_w) / 2;
        f.render_widget(
            Paragraph::new(Line::from(ctrl_spans)),
            Rect {
                x: ctrl_start,
                width: ctrl_r.width.saturating_sub(ctrl_start - ctrl_r.x),
                ..ctrl_r
            },
        );

        // Thin modern line scrubber with pixel-centered box-drawing thumb: 0:19 ━━━━━━╋────────── 2:45
        let pos = self.pb.position();
        let pos_s = fmt_time(pos);
        let tot_s = self
            .pb
            .total()
            .map(fmt_time)
            .unwrap_or_else(|| "--:--".into());
        let ratio = self
            .pb
            .total()
            .filter(|t| !t.is_zero())
            .map(|t| (pos.as_secs_f64() / t.as_secs_f64()).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let bar_w = scrub_r
            .width
            .saturating_sub((pos_s.len() + tot_s.len() + 2) as u16) as usize;
        let bar_x = scrub_r.x + pos_s.len() as u16 + 1;
        hits.gauge = Rect {
            x: bar_x,
            y: scrub_r.y,
            width: bar_w as u16,
            height: 1,
        };
        let filled = ((ratio * bar_w.saturating_sub(1) as f64).round() as usize)
            .min(bar_w.saturating_sub(1));
        let remain = bar_w.saturating_sub(filled + 1);
        let scrub_line = if bar_w >= 3 {
            Line::from(vec![
                Span::styled(format!("{pos_s} "), Style::new().fg(self.theme.text_muted)),
                Span::styled("━".repeat(filled), Style::new().fg(self.theme.teal)),
                Span::styled("╋", Style::new().fg(self.theme.text_primary).bold()),
                Span::styled("─".repeat(remain), Style::new().fg(self.theme.border_muted)),
                Span::styled(format!(" {tot_s}"), Style::new().fg(self.theme.text_muted)),
            ])
        } else {
            Line::from(Span::styled(
                format!("{pos_s} / {tot_s}"),
                Style::new().fg(self.theme.text_muted),
            ))
        };
        f.render_widget(Paragraph::new(scrub_line), scrub_r);

        // ── Right: Clean Volume slider only (EQ lives in right panel) ──
        let [_, vol_row] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(right_c);
        let vol_pct = (self.pb.volume() * 100.0).round() as u32;
        let vbar_w = vol_row.width.saturating_sub(11).min(12) as usize;
        let vfilled = ((self.pb.volume() as f64 * vbar_w as f64).round() as usize).min(vbar_w);
        let vremain = vbar_w.saturating_sub(vfilled);
        let vol_txt = format!(" {:>3}%", vol_pct);
        let total_vw = (4 + vbar_w + vol_txt.len()) as u16;
        let vx = vol_row.x + vol_row.width.saturating_sub(total_vw);
        hits.buttons.push((
            Rect {
                x: vx,
                y: vol_row.y,
                width: 2,
                height: 1,
            },
            Click::VolDown,
        ));
        hits.buttons.push((
            Rect {
                x: vx + 2 + vbar_w as u16,
                y: vol_row.y,
                width: 2,
                height: 1,
            },
            Click::VolUp,
        ));
        let vol_line = Line::from(vec![
            Span::styled("- ", Style::new().fg(self.theme.text_muted).bold()),
            Span::styled("━".repeat(vfilled), Style::new().fg(self.theme.teal)),
            Span::styled(
                "─".repeat(vremain),
                Style::new().fg(self.theme.border_muted),
            ),
            Span::styled(" +", Style::new().fg(self.theme.text_muted).bold()),
            Span::styled(vol_txt, Style::new().fg(self.theme.text_primary)),
        ]);
        f.render_widget(
            Paragraph::new(vol_line),
            Rect {
                x: vx,
                width: vol_row.width.saturating_sub(vx - vol_row.x),
                ..vol_row
            },
        );
    }

    fn draw_footer(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let items: [(&str, &str, Click); 5] = [
            ("/", s.foot_commands, Click::OpenCommands),
            ("f", s.foot_favorite, Click::FavoriteKey),
            ("e", s.foot_equalizer, Click::CycleEqualizer),
            ("?", s.foot_help, Click::HelpKey),
            ("q", s.foot_quit, Click::QuitKey),
        ];
        let total_w: usize = items
            .iter()
            .map(|(k, d, _)| k.len() + display_width(d) + 6)
            .sum();
        let mut x = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        let mut spans = vec![];
        for (k, d, click) in items {
            let w = (k.len() + display_width(d) + 3) as u16;
            hits.buttons.push((
                Rect {
                    x,
                    y: area.y,
                    width: w,
                    height: 1,
                },
                click,
            ));
            spans.push(Span::styled("[", Style::new().dark_gray()));
            spans.push(Span::styled(k, Style::new().fg(self.theme.amber).bold()));
            spans.push(Span::styled("] ", Style::new().dark_gray()));
            spans.push(Span::raw(d));
            spans.push(Span::raw("   "));
            x += w + 3;
        }
        let start = area.x + (area.width as usize).saturating_sub(total_w) as u16 / 2;
        f.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect {
                x: start,
                width: area.width.saturating_sub(start - area.x),
                ..area
            },
        );
    }

    fn draw_help(&self, f: &mut Frame, area: Rect) {
        let s = self.lang.strings();
        let lines: Vec<Line> = s
            .help_rows
            .iter()
            .map(|(k, d)| {
                let pad = 19usize.saturating_sub(display_width(k));
                Line::from(vec![
                    Span::styled(
                        format!("{k}{}", " ".repeat(pad)),
                        Style::new().fg(self.theme.teal).bold(),
                    ),
                    Span::raw(*d),
                ])
            })
            .collect();
        let w = 78.min(area.width);
        let h = (s.help_rows.len() as u16 + 2).min(area.height);
        let r = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        f.render_widget(
            Paragraph::new(lines)
                .style(
                    Style::new()
                        .bg(self.theme.bg_surface)
                        .fg(self.theme.text_primary),
                )
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_type(BorderType::Rounded)
                        .border_style(self.theme.accent)
                        .style(
                            Style::new()
                                .bg(self.theme.bg_surface)
                                .fg(self.theme.text_primary),
                        )
                        .title(Line::from(s.help_title).fg(self.theme.teal).bold()),
                ),
            r,
        );
    }

    fn draw_picker(&mut self, f: &mut Frame, hits: &mut HitMap, area: Rect) {
        let s = self.lang.strings();
        let Some(p) = self.picker.as_mut() else {
            return;
        };
        let w = 74.min(area.width);
        let h = area.height.saturating_sub(4).clamp(8, 26).min(area.height);
        let r = Rect {
            x: area.x + (area.width - w) / 2,
            y: area.y + (area.height - h) / 2,
            width: w,
            height: h,
        };
        f.render_widget(Clear, r);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(self.theme.accent)
            .style(
                Style::new()
                    .bg(self.theme.bg_surface)
                    .fg(self.theme.text_primary),
            )
            .title(Line::from(s.picker_title).fg(self.theme.teal).bold())
            .title_bottom(Line::from(s.picker_hint).fg(self.theme.text_muted));
        let inner = block.inner(r);
        f.render_widget(block, r);
        let [head, list, button] = Layout::vertical([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(inner);

        f.render_widget(
            Paragraph::new(vec![
                Line::from(p.cwd.to_string_lossy().to_string())
                    .fg(self.theme.accent)
                    .bold(),
                Line::from(format!("{} {}", p.audio_count, s.picker_audio_suffix))
                    .fg(self.theme.teal),
            ]),
            head,
        );

        hits.picker_open = true;
        hits.picker_list = list;
        let items: Vec<ListItem> = p
            .entries
            .iter()
            .map(|(name, _)| {
                if name == ".." {
                    ListItem::new(Line::from(s.picker_parent).dark_gray())
                } else {
                    ListItem::new(Line::from(vec![
                        Span::styled("▸ ", Style::new().fg(self.theme.accent)),
                        Span::raw(format!("{name}/")),
                    ]))
                }
            })
            .collect();
        f.render_stateful_widget(
            List::new(items).highlight_style(
                Style::new()
                    .bg(self.theme.accent)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            ),
            list,
            &mut p.state,
        );
        hits.picker_offset = p.state.offset();
        let total = p.entries.len();
        let offset = p.state.offset();
        render_list_scrollbar(f, r, list, total, offset, self.theme.accent, self.theme);

        let label = s.picker_select;
        let bw = display_width(label) as u16;
        hits.picker_select = Rect {
            x: button.x + (button.width.saturating_sub(bw)) / 2,
            width: bw.min(button.width),
            ..button
        };
        f.render_widget(
            Paragraph::new(Span::styled(
                label,
                Style::new().fg(self.theme.accent).bold(),
            )),
            hits.picker_select,
        );
    }
}

fn fmt_time(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}
