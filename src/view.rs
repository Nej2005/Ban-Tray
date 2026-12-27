//! Panel layout and drawing. `targets` is the single source for what can be clicked.
use crate::{
    canvas::{rect, Align::*, Canvas, Rect},
    providers::{Limit, Provider},
    signin::{SignIn, Step},
    theme::Theme,
    ui::{App, Row, LOW, STALE},
};
use chrono::{DateTime, Local, Utc};

pub const WIDTH: f32 = 480.;
const PAD: f32 = 16.;
const INNER: f32 = WIDTH - 2. * PAD;
const TABS_TOP: f32 = 66.;
const TAB_H: f32 = 46.;
const TAB_GAP: f32 = 8.;
/// Height of the add button when it has a row of its own.
const ADD_H: f32 = 30.;
/// Text size of a tab's name, shared with the rename box.
pub const NAME_SIZE: f32 = 12.5;
const PENCIL: f32 = 24.;
/// Room for the quota left, at the right of a tab.
const LEFT_W: f32 = 64.;
const CARD_H: f32 = 168.;
const CARD_GAP: f32 = 10.;
const CARDS_PER_PAGE: usize = 4;
const FOOT: f32 = 24.;

/// Height of the only card when there are no accounts. It also fits the sign-in steps.
const EMPTY_H: f32 = 214.;
/// The name in block letters, made by `assets/logo.py`: width, height, then a byte per cell.
static NAME: &[u8] = include_bytes!("../assets/name.cells");

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Tab(usize),
    Rename,
    Page(usize),
    Add,
    Theme,
    Refresh,
    More,
    Close,
    /// Starts the open sign-in over, which opens its page again.
    Retry,
    Cancel,
    OpenClaude,
}

fn cards_top(accounts: usize) -> f32 {
    if accounts == 0 {
        return TABS_TOP;
    }
    let add = add_rect(accounts);
    add.y + add.h + CARD_GAP
}
pub fn height(accounts: usize) -> f32 {
    let cards = if accounts == 0 {
        EMPTY_H
    } else {
        2. * CARD_H + CARD_GAP
    };
    cards_top(accounts) + cards + FOOT
}
pub fn pages(row: &Row) -> usize {
    row.reading
        .as_ref()
        .map_or(1, |r| r.limits.len().div_ceil(CARDS_PER_PAGE).max(1))
}

/// Tabs fill two columns that line up with the cards.
fn tab_rect(i: usize) -> Rect {
    let width = (INNER - CARD_GAP) / 2.;
    rect(
        PAD + (i % 2) as f32 * (width + CARD_GAP),
        TABS_TOP + (i / 2) as f32 * (TAB_H + TAB_GAP),
        width,
        TAB_H,
    )
}
/// The add button always follows the last tab. It takes the free half of an unfinished row, and
/// a slim row of its own when there is none.
fn add_rect(accounts: usize) -> Rect {
    let next = tab_rect(accounts);
    if accounts % 2 == 1 {
        next
    } else {
        rect(PAD, next.y, INNER, ADD_H)
    }
}
/// Where the selected tab shows its name.
pub fn name_box(s: &App) -> Rect {
    let r = tab_rect(s.selected);
    rect(r.x + 11., r.y + 6., r.w - 22. - LEFT_W, 17.)
}

/// The sign-in steps cover everything under the header.
const SIGN_IN: Rect = rect(PAD, TABS_TOP, INNER, EMPTY_H);
/// Where the pasted sign-in code is typed.
pub const CODE_BOX: Rect = rect(PAD + 26., TABS_TOP + 122., INNER - 52., 18.);

/// Where targets overlap, the first one wins.
pub fn targets(s: &App) -> Vec<(Rect, Hit)> {
    let button = |i: f32| rect(WIDTH - PAD - 32. - i * 36., 8., 32., 32.);
    if s.signin.is_some() {
        let y = SIGN_IN.y + SIGN_IN.h - 46.;
        return vec![
            (button(1.), Hit::Theme),
            (button(0.), Hit::Close),
            (rect(PAD + 14., y, 168., 32.), Hit::Retry),
            (rect(PAD + 190., y, 84., 32.), Hit::Cancel),
        ];
    }
    let mut all = vec![
        (button(3.), Hit::Theme),
        (button(2.), Hit::Refresh),
        (button(1.), Hit::More),
        (button(0.), Hit::Close),
    ];
    let n = s.rows.len();
    let top = cards_top(n);
    if n == 0 {
        all.push((rect(PAD, top, INNER, EMPTY_H), Hit::Add));
        return all;
    }
    let row = &s.rows[s.selected];
    if row.account.provider == Provider::Claude && row.reading.is_none() && !row.error.is_empty() {
        all.push((rect(PAD + 14., top + 130., 140., 28.), Hit::OpenClaude));
    }
    let open = tab_rect(s.selected);
    let pencil = rect(open.x + open.w - PENCIL - 4., open.y + 20., PENCIL, PENCIL);
    all.push((pencil, Hit::Rename));
    all.extend((0..n).map(|i| (tab_rect(i), Hit::Tab(i))));
    all.push((add_rect(n), Hit::Add));
    let count = s.rows.get(s.selected).map_or(1, pages);
    if count > 1 {
        let left = (WIDTH - count as f32 * 20.) / 2.;
        for i in 0..count {
            let area = rect(left + i as f32 * 20., height(n) - FOOT, 20., FOOT);
            all.push((area, Hit::Page(i)));
        }
    }
    all
}

pub fn draw(c: &mut Canvas, s: &App) {
    let t = s.theme;
    let name = NAME[2..].iter().map(|v| *v != 0);
    c.cells(PAD, 15., NAME[0] as usize, name, t.ink);
    let (status, stale) = status(s);
    let ink = if stale { t.ink } else { t.muted };
    c.text(rect(PAD, 43., INNER, 17.), &status, 11.5, false, ink, Left);
    if let Some(signin) = &s.signin {
        sign_in(c, t, signin);
    }

    for (r, hit) in targets(s) {
        let hovered = s.hover == Some(hit);
        let (x, y) = (r.x + r.w / 2., r.y + r.h / 2.);
        match hit {
            Hit::Tab(i) => tab(c, r, s, i, hovered),
            // Drawn with its tab, which would otherwise cover it.
            Hit::Rename => {}
            Hit::Retry => {
                let failed = matches!(&s.signin, Some(x) if matches!(x.step, Step::Failed(_)));
                let label = if failed {
                    "Try again"
                } else {
                    "Open the page again"
                };
                button(c, t, r, label, hovered)
            }
            Hit::Cancel => button(c, t, r, "Cancel", hovered),
            // Drawn with its card, for the same reason.
            Hit::OpenClaude => {}
            Hit::Page(i) => {
                let color = if i == s.page || hovered { t.ink } else { t.dim };
                c.dot(x, y, 3., color);
            }
            Hit::Add if s.rows.is_empty() => {
                c.round_rect(r, 14., if hovered { t.hover } else { t.card });
                heading(c, t, r, "Add an account", "Sign in through your browser");
                plus(c, x, y + 20., 12., t.ink);
            }
            Hit::Add => {
                c.round_rect(r, 10., if hovered { t.hover } else { t.card });
                let ink = if hovered { t.ink } else { t.muted };
                plus(c, x - 43., y, 5., ink);
                let label = rect(r.x + 16., r.y, r.w, r.h);
                c.text(label, "Add account", 12., true, ink, Center);
            }
            _ => {
                if hovered {
                    c.round_rect(r, 8., t.hover);
                }
                let ink = if hovered { t.ink } else { t.muted };
                match hit {
                    Hit::Theme if s.mode.light() => {
                        let back = if hovered { t.hover } else { t.bg };
                        moon(c, x, y, ink, back)
                    }
                    Hit::Theme => sun(c, x, y, ink),
                    Hit::Refresh => refresh_icon(c, x, y, if s.busy { t.dim } else { ink }),
                    Hit::More => (-1..=1).for_each(|i| c.dot(x + i as f32 * 5., y, 1.5, ink)),
                    _ => {
                        c.line((x - 4.5, y - 4.5), (x + 4.5, y + 4.5), 1.5, ink);
                        c.line((x - 4.5, y + 4.5), (x + 4.5, y - 4.5), 1.5, ink);
                    }
                }
            }
        }
    }

    if s.signin.is_some() {
        return;
    }
    let Some(row) = s.rows.get(s.selected) else {
        return;
    };
    let top = cards_top(s.rows.len());
    let Some(reading) = &row.reading else {
        let r = rect(PAD, top, INNER, CARD_H);
        c.round_rect(r, 14., t.card);
        let state = if s.busy {
            "Reading quota…"
        } else {
            "No reading yet"
        };
        heading(c, t, r, row.account.provider.name(), state);
        matrix(
            c,
            t,
            rect(r.x + 14., r.y + 56., r.w - 28., 42.),
            "--",
            t.muted,
        );
        let message = rect(r.x + 14., r.y + 106., r.w - 28., 44.);
        c.text(message, &row.error, 12.5, false, t.ink, Wrap);
        if let Some((r, hit)) = targets(s).iter().find(|(_, h)| *h == Hit::OpenClaude) {
            button(c, t, *r, "Open Claude Code", s.hover == Some(*hit));
        }
        return;
    };
    let limits: Vec<_> = reading
        .limits
        .iter()
        .skip(s.page * CARDS_PER_PAGE)
        .take(CARDS_PER_PAGE)
        .collect();
    for (i, limit) in limits.iter().enumerate() {
        card(c, t, card_rect(top, i, limits.len()), limit);
    }
}

/// One or two cards use the full width. A third card fills the second row.
fn card_rect(top: f32, i: usize, count: usize) -> Rect {
    let (column, line) = if count <= 2 { (0, i) } else { (i % 2, i / 2) };
    let wide = count <= 2 || (count == 3 && i == 2);
    let half = (INNER - CARD_GAP) / 2.;
    rect(
        PAD + column as f32 * (half + CARD_GAP),
        top + line as f32 * (CARD_H + CARD_GAP),
        if wide { INNER } else { half },
        CARD_H,
    )
}

fn button(c: &mut Canvas, t: &Theme, r: Rect, label: &str, hovered: bool) {
    let (fill, ink) = if hovered {
        (t.ink, t.bg)
    } else {
        (t.unlit, t.ink)
    };
    c.round_rect(r, 8., fill);
    c.text(r, label, 12., true, ink, Center);
}

fn sign_in(c: &mut Canvas, t: &Theme, s: &SignIn) {
    let r = SIGN_IN;
    c.round_rect(r, 14., t.card);
    let (sub, text) = match &s.step {
        Step::Opening => (
            "Opening your browser…",
            "Google's sign-in page opens in a moment.",
        ),
        Step::Browser => (
            "Waiting for your browser…",
            "Sign in to the account you want to add. To use a Google account, choose \
             Continue with Google. This panel updates when you finish.",
        ),
        Step::Code => (
            "Waiting for your code…",
            "Choose the Google account to add in your browser. Then copy the code it \
             shows, paste it here and press Enter.",
        ),
        Step::Checking => ("Checking the code…", "This takes a few seconds."),
        Step::Failed(reason) => ("The sign-in did not finish", reason.as_str()),
    };
    let title = format!("Sign in to {}", s.provider.name());
    heading(c, t, r, &title, sub);
    let message = rect(r.x + 14., r.y + 58., r.w - 28., 52.);
    c.text(message, text, 12.5, false, t.ink, Wrap);
    if s.step == Step::Code {
        let field = rect(r.x + 14., CODE_BOX.y - 9., r.w - 28., 36.);
        c.round_rect(field, 8., t.dim);
        let inside = rect(field.x + 1., field.y + 1., field.w - 2., field.h - 2.);
        c.round_rect(inside, 7., t.bg);
    }
}

fn heading(c: &mut Canvas, t: &Theme, r: Rect, title: &str, sub: &str) {
    let (x, w) = (r.x + 14., r.w - 28.);
    c.text(rect(x, r.y + 12., w, 18.), title, 13., true, t.ink, Left);
    c.text(rect(x, r.y + 30., w, 16.), sub, 11.5, false, t.muted, Left);
}

fn email(row: &Row) -> Option<&str> {
    row.reading.as_ref()?.email.as_deref()
}
fn tab(c: &mut Canvas, r: Rect, s: &App, i: usize, hovered: bool) {
    let t = s.theme;
    let (row, selected) = (&s.rows[i], i == s.selected);
    let fill = match (selected, hovered) {
        (true, _) => t.ink,
        (_, true) => t.hover,
        _ => t.card,
    };
    let (ink, sub_ink) = if selected {
        (t.bg, t.on_ink)
    } else {
        (t.ink, t.muted)
    };
    c.round_rect(r, 10., fill);
    let (x, w) = (r.x + 11., r.w - 22.);
    let name = rect(x, r.y + 6., w - LEFT_W, 17.);
    c.text(name, row.account.name(), NAME_SIZE, true, ink, Left);

    let left = rect(x + w - LEFT_W, r.y + 6., LEFT_W, 17.);
    match row.lowest() {
        Some(n) if n <= LOW => {
            let pill = rect(left.x + 8., left.y, LEFT_W - 8., left.h);
            c.round_rect(pill, 8.5, ink);
            c.text(pill, &format!("{n}% left"), 10.5, true, fill, Center);
        }
        Some(n) => c.text(left, &format!("{n}% left"), 11., false, ink, Right),
        None => c.text(left, "No reading", 11., false, sub_ink, Right),
    }

    // A tab named after something else still says whose account it is.
    let provider = row.account.provider.name();
    let sub = match email(row) {
        Some(email) if row.account.name().starts_with(provider) => email.to_owned(),
        Some(email) => format!("{provider} · {email}"),
        None => provider.to_owned(),
    };
    let sub_w = if selected { w - PENCIL + 4. } else { w };
    c.text(
        rect(x, r.y + 24., sub_w, 15.),
        &sub,
        10.5,
        false,
        sub_ink,
        Left,
    );
    if selected {
        let active = s.hover == Some(Hit::Rename) || s.editor != 0;
        let color = if active { t.bg } else { t.on_ink };
        pencil(c, r.x + r.w - 16., r.y + 32., color);
    }
    if selected && s.editor != 0 {
        c.round_rect(rect(x, r.y + 23., name.w, 1.), 0., t.bg);
    }
}

fn card(c: &mut Canvas, t: &Theme, r: Rect, limit: &Limit) {
    let now = Utc::now().timestamp();
    let elapsed = limit.reset.is_some_and(|t| t <= now);
    let color = if elapsed { t.muted } else { t.ink };
    let left = limit.percent();
    c.round_rect(r, 14., t.card);
    let sub = format!("{} quota left", limit.window);
    heading(c, t, r, &limit.name, &sub);
    if left <= LOW && !elapsed {
        let (word, w) = if left == 0 {
            ("Used up", 56.)
        } else {
            ("Low", 36.)
        };
        let pill = rect(r.x + r.w - 14. - w, r.y + 13., w, 18.);
        c.round_rect(pill, 9., t.ink);
        c.text(pill, word, 10.5, true, t.bg, Center);
    }
    let (x, w) = (r.x + 14., r.w - 28.);
    let area = rect(x, r.y + 56., w, 42.);
    matrix(c, t, area, &format!("{left}%"), color);
    bar(c, t, x, r.y + 110., w, limit.remaining, color);

    let foot = rect(x, r.y + 138., w, 18.);
    let (note, time) = match limit.reset {
        Some(t) if elapsed => ("Already reset".into(), clock(t)),
        Some(t) => (format!("Resets in {}", countdown(t - now)), clock(t)),
        None => ("Reset time not reported".into(), String::new()),
    };
    c.text(foot, &note, 11., false, t.muted, Left);
    c.text(foot, &time, 11., true, t.ink, Right);
}

/// Two rows of rounded cells that empty from the right as quota is used.
fn bar(c: &mut Canvas, t: &Theme, x: f32, y: f32, w: f32, remaining: f64, color: u32) {
    let columns = ((w + 2.) / 10.).round();
    let step = (w + 2.) / columns;
    let cells = columns as usize * 2;
    let mut lit = (remaining / 100. * cells as f64).round() as usize;
    // Rounding must not hide the first bit of use or the last bit of quota.
    if remaining > 0. && remaining < 100. {
        lit = lit.clamp(1, cells - 1);
    }
    for i in 0..cells {
        let cell = rect(
            x + (i / 2) as f32 * step,
            y + (i % 2) as f32 * 10.,
            step - 2.,
            8.,
        );
        c.round_rect(cell, 2.5, if i < lit { color } else { t.unlit });
    }
}

/// A dot-matrix display: 5x7 characters lit on a full grid of dim dots.
fn matrix(c: &mut Canvas, t: &Theme, r: Rect, s: &str, color: u32) {
    // A whole number of device pixels between dots keeps every dot identical.
    let step = (r.h / 7. * c.scale).round() / c.scale;
    let columns = (r.w / step) as usize;
    let glyphs: Vec<_> = s.chars().map(glyph).collect();
    for row in 0..7 {
        for column in 0..columns {
            let lit = column % 6 < 5
                && glyphs
                    .get(column / 6)
                    .is_some_and(|g| g[row] & (16 >> (column % 6)) != 0);
            let (x, y) = (
                r.x + (column as f32 + 0.5) * step,
                r.y + (row as f32 + 0.5) * step,
            );
            let (radius, color) = if lit { (0.43, color) } else { (0.3, t.unlit) };
            c.dot(x, y, radius * step, color);
        }
    }
}
fn glyph(ch: char) -> [u8; 7] {
    match ch {
        '0' => [14, 17, 17, 17, 17, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [31, 2, 4, 2, 1, 17, 14],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 30, 1, 1, 17, 14],
        '6' => [6, 8, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 2, 12],
        '%' => [24, 25, 2, 4, 8, 19, 3],
        '-' => [0, 0, 0, 31, 0, 0, 0],
        _ => [0; 7],
    }
}

fn sun(c: &mut Canvas, x: f32, y: f32, color: u32) {
    c.dot(x, y, 3.2, color);
    for i in 0..8 {
        let (sin, cos) = (i as f32 * 45.).to_radians().sin_cos();
        let at = |radius: f32| (x + radius * cos, y + radius * sin);
        c.line(at(5.4), at(7.), 1.4, color);
    }
}
fn moon(c: &mut Canvas, x: f32, y: f32, color: u32, back: u32) {
    c.dot(x - 0.5, y + 0.5, 6.4, color);
    c.dot(x + 2.6, y - 2.4, 5.4, back);
}
fn pencil(c: &mut Canvas, x: f32, y: f32, color: u32) {
    c.line((x - 1.8, y + 1.8), (x + 3.2, y - 3.2), 3., color);
    c.line((x - 4.6, y + 4.6), (x - 2.8, y + 2.8), 1.4, color);
}
fn plus(c: &mut Canvas, x: f32, y: f32, size: f32, color: u32) {
    c.line((x - size, y), (x + size, y), 1.5, color);
    c.line((x, y - size), (x, y + size), 1.5, color);
}
fn refresh_icon(c: &mut Canvas, x: f32, y: f32, color: u32) {
    let at = |degrees: f32| {
        let (sin, cos) = degrees.to_radians().sin_cos();
        (x + 6. * cos, y + 6. * sin)
    };
    for step in 0..14 {
        let from = step as f32 * 20.;
        c.line(at(from), at(from + 20.), 1.5, color);
    }
    let tip = at(280.);
    c.line(tip, (tip.0 - 3.5, tip.1 - 2.5), 1.5, color);
    c.line(tip, (tip.0 - 2.5, tip.1 + 3.5), 1.5, color);
}

fn theme_hint(s: &App) -> &'static str {
    if s.mode.light() {
        "Switch to dark mode (T)"
    } else {
        "Switch to light mode (T)"
    }
}
/// The line under the title, and whether it needs attention.
fn status(s: &App) -> (String, bool) {
    if s.editor != 0 {
        return ("Enter to save, Esc to cancel".into(), false);
    }
    // Tabs may cut a long email short, so hovering shows all of it.
    if let Some(Hit::Tab(i)) = s.hover {
        let hint = match s.rows.get(i).and_then(email) {
            Some(email) => format!("{email} · right-click to rename or remove"),
            None => "Right-click to rename or remove".into(),
        };
        return (hint, false);
    }
    if s.signin.is_some() {
        let hint = match s.hover {
            Some(Hit::Theme) => theme_hint(s),
            _ => "Your other accounts stay signed in. Press Esc to cancel.",
        };
        return (hint.into(), false);
    }
    let hint = match s.hover {
        Some(Hit::Theme) => theme_hint(s),
        Some(Hit::OpenClaude) => "Opens a new window for this account",
        Some(Hit::Rename) => "Rename this tab (F2)",
        Some(Hit::Refresh) => "Refresh all accounts (R)",
        Some(Hit::More) => "More options (A)",
        Some(Hit::Close) => "Close (Esc)",
        Some(Hit::Add) => "Sign in to another account",
        _ => "",
    };
    if !hint.is_empty() {
        return (hint.into(), false);
    }
    if s.busy {
        return ("Refreshing…".into(), false);
    }
    let Some(row) = s.rows.get(s.selected) else {
        return ("No accounts yet".into(), false);
    };
    let Some(reading) = &row.reading else {
        return ("No reading yet".into(), false);
    };
    let seconds = (Utc::now().timestamp() - reading.at).max(0);
    let minutes = seconds / 60;
    let age = if minutes < 1 {
        "just now".into()
    } else {
        format!("{} ago", countdown(minutes * 60))
    };
    let stale = seconds >= STALE;
    if stale && row.account.provider == Provider::Claude {
        let text = format!("Updated {age} · run /usage in Claude Code to update");
        return (text, true);
    }
    let text = match email(row) {
        Some(email) => format!("{email} · updated {age}"),
        None => format!("Updated {age}"),
    };
    (text, stale)
}
const GLANCE_PAD: f32 = 10.;
const GLANCE_W: f32 = 190.;
/// The size of the summary beside the tray icon.
pub fn glance_size(accounts: usize) -> (f32, f32) {
    let (columns, rows) = (accounts.clamp(1, 2), accounts.div_ceil(2).max(1));
    let along = |n: usize, each: f32| n as f32 * (each + TAB_GAP) - TAB_GAP + 2. * GLANCE_PAD;
    (along(columns, GLANCE_W), along(rows, TAB_H))
}
/// Two columns, like the tabs. An odd last account fills its row.
fn glance_rect(i: usize, accounts: usize) -> Rect {
    let last = i + 1 == accounts && i.is_multiple_of(2);
    let w = if last {
        glance_size(accounts).0 - 2. * GLANCE_PAD
    } else {
        GLANCE_W
    };
    rect(
        GLANCE_PAD + (i % 2) as f32 * (GLANCE_W + TAB_GAP),
        GLANCE_PAD + (i / 2) as f32 * (TAB_H + TAB_GAP),
        w,
        TAB_H,
    )
}
/// One account in the summary. Returns the area kept free beside its name.
fn glance_card(c: &mut Canvas, t: &Theme, r: Rect, name: &str, sub: &str, side: f32) -> Rect {
    c.round_rect(r, 10., t.card);
    let (x, w) = (r.x + 11., r.w - 22.);
    let area = rect(x, r.y + 6., w - side, 17.);
    c.text(area, name, NAME_SIZE, true, t.ink, Left);
    let area = rect(x, r.y + 24., w, 15.);
    c.text(area, sub, 10.5, false, t.muted, Left);
    rect(x + w - side, r.y + 6., side, 17.)
}
/// Every account in one look, drawn like the panel's tabs: its name over the quota left.
pub fn draw_glance(c: &mut Canvas, s: &App) {
    let t = s.theme;
    if s.rows.is_empty() {
        let r = glance_rect(0, 1);
        glance_card(c, t, r, "No accounts yet", "Click to add one", 0.);
    }
    for (i, row) in s.rows.iter().enumerate() {
        let sub = quota_left(&row.windows());
        let now = Utc::now().timestamp();
        let age = row.reading.as_ref().map_or(0, |r| now - r.at);
        // As with the tray icon, an old reading does not count as low.
        let (stale, low) = (age >= STALE, row.lowest().is_some_and(|n| n <= LOW));
        let side = match (stale, low) {
            (true, _) => 46.,
            (_, true) => 36.,
            _ => 0.,
        };
        let r = glance_rect(i, s.rows.len());
        let side = glance_card(c, t, r, row.account.name(), &sub, side);
        if stale {
            c.text(side, &short_age(age), 10.5, false, t.muted, Right);
        } else if low {
            c.round_rect(side, 8.5, t.ink);
            c.text(side, "Low", 10.5, true, t.bg, Center);
        }
    }
}
/// Such as "5-hour 82% · Weekly 47% left".
fn quota_left(windows: &[(&str, Option<u8>)]) -> String {
    if windows.is_empty() {
        return "No reading yet".into();
    }
    let last = windows.iter().rposition(|(_, left)| left.is_some());
    let parts = windows.iter().enumerate().map(|(i, (window, left))| {
        let end = if Some(i) == last { " left" } else { "" };
        match left {
            Some(n) => format!("{window} {n}%{end}"),
            None => format!("{window} reset"),
        }
    });
    parts.collect::<Vec<_>>().join(" · ")
}
fn short_age(seconds: i64) -> String {
    match seconds {
        s if s >= 86400 => format!("{}d ago", s / 86400),
        s if s >= 3600 => format!("{}h ago", s / 3600),
        s => format!("{}m ago", s / 60),
    }
}
fn countdown(seconds: i64) -> String {
    let (d, h, m) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    match (d, h, m) {
        (0, 0, 0) => "under 1m".into(),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}
fn clock(t: i64) -> String {
    let Some(time) = DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&Local)) else {
        return "Unknown".into();
    };
    let today = time.date_naive() == Local::now().date_naive();
    let format = if today {
        "%-I:%M %p"
    } else {
        "%b %-d, %-I:%M %p"
    };
    time.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn countdowns_use_the_two_largest_units() {
        assert_eq!(countdown(30), "under 1m");
        assert_eq!(countdown(14 * 60), "14m");
        assert_eq!(countdown(2 * 3600 + 5 * 60), "2h 5m");
        assert_eq!(countdown(4 * 86400 + 60), "4d");
        assert_eq!(countdown(6 * 86400 + 18 * 3600 + 59 * 60), "6d 18h");
    }
    #[test]
    fn ages_fit_beside_a_name() {
        assert_eq!(short_age(25 * 60), "25m ago");
        assert_eq!(short_age(4 * 3600 + 51 * 60), "4h ago");
        assert_eq!(short_age(50 * 3600), "2d ago");
    }
    #[test]
    fn the_summary_lists_only_the_limits_an_account_has() {
        let (five, week) = (("5-hour", Some(82)), ("Weekly", Some(96)));
        assert_eq!(quota_left(&[five, week]), "5-hour 82% · Weekly 96% left");
        assert_eq!(quota_left(&[week]), "Weekly 96% left");
        let reset = [("5-hour", None), week];
        assert_eq!(quota_left(&reset), "5-hour reset · Weekly 96% left");
        let reset = [five, ("Weekly", None)];
        assert_eq!(quota_left(&reset), "5-hour 82% left · Weekly reset");
        assert_eq!(quota_left(&[("Weekly", None)]), "Weekly reset");
        assert_eq!(quota_left(&[]), "No reading yet");
    }
    #[test]
    fn the_summary_fits_every_account() {
        for n in 1..=9 {
            let (width, height) = glance_size(n);
            for i in 0..n {
                let r = glance_rect(i, n);
                assert!(r.x >= GLANCE_PAD && r.x + r.w <= width - GLANCE_PAD);
                assert!(r.y >= GLANCE_PAD && r.y + r.h <= height - GLANCE_PAD);
            }
            let last = glance_rect(n - 1, n);
            assert_eq!(last.x + last.w, width - GLANCE_PAD);
            assert_eq!(last.y + last.h, height - GLANCE_PAD);
        }
    }
    #[test]
    fn cards_stay_inside_the_panel() {
        for count in 1..=CARDS_PER_PAGE {
            for i in 0..count {
                let r = card_rect(0., i, count);
                assert!(r.x >= PAD && r.x + r.w <= WIDTH - PAD + 0.01);
                assert!(r.y + r.h <= 2. * CARD_H + CARD_GAP);
            }
        }
    }
    #[test]
    fn tabs_leave_no_gaps_and_the_add_button_comes_last() {
        for n in 1..=9 {
            let mut all: Vec<_> = (0..n).map(tab_rect).collect();
            all.push(add_rect(n));
            for pair in all.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                assert!(b.y > a.y || (b.y == a.y && b.x >= a.x + a.w));
            }
            for r in &all {
                // Every row reaches both edges of the panel's content.
                let row = all.iter().filter(|o| o.y == r.y);
                let (left, right) =
                    row.fold((WIDTH, 0f32), |(a, b), o| (a.min(o.x), b.max(o.x + o.w)));
                assert_eq!((left, right), (PAD, WIDTH - PAD));
                assert!(r.y + r.h < cards_top(n));
            }
        }
    }
}
