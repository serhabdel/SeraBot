//! Static checks over the console stylesheets: tokens exist, a removed focus
//! outline has a replacement, and text colours stay readable in both themes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable directory") {
        let path = entry.expect("readable entry").path();
        if path.is_dir() {
            files(&path, extension, out);
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        }
    }
}

fn without_comments(css: &str) -> String {
    let mut out = String::new();
    let mut rest = css;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    out.push_str(rest);
    out.replace('\r', "")
}

/// Every stylesheet as `(file name, text without comments)`.
fn sheets() -> Vec<(String, String)> {
    let mut paths = Vec::new();
    files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("assets"),
        "css",
        &mut paths,
    );
    paths.sort();
    paths
        .iter()
        .map(|p| {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            (name, without_comments(&fs::read_to_string(p).unwrap()))
        })
        .collect()
}

fn sheet(name: &str) -> String {
    sheets().into_iter().find(|(n, _)| n == name).unwrap().1
}

/// Innermost rules as `(selector, body)`; at-rule wrappers are skipped.
fn rules(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let (mut start, mut open) = (0, None);
    for (i, c) in css.char_indices() {
        match c {
            '{' => {
                if let Some(o) = open {
                    start = o + 1;
                }
                open = Some(i);
            }
            '}' => {
                if let Some(o) = open.take() {
                    let selector = css[start..o].trim().to_string();
                    out.push((selector, css[o + 1..i].to_string()));
                }
                start = i + 1;
            }
            ';' if open.is_none() => start = i + 1,
            _ => {}
        }
    }
    out
}

fn name_len(text: &str) -> usize {
    text.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(text.len())
}

/// Custom properties written as `--name:`, in CSS or in inline styles.
fn definitions(text: &str, out: &mut BTreeSet<String>) {
    for (i, _) in text.match_indices("--") {
        let len = name_len(&text[i..]);
        if text[i + len..].trim_start().starts_with(':') {
            out.insert(text[i..i + len].to_string());
        }
    }
}

#[test]
fn every_variable_used_without_fallback_is_defined() {
    let mut defined = BTreeSet::new();
    for (_, css) in sheets() {
        definitions(&css, &mut defined);
    }
    let mut sources = Vec::new();
    files(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        "rs",
        &mut sources,
    );
    for path in sources {
        definitions(&fs::read_to_string(path).unwrap(), &mut defined);
    }
    let mut missing = Vec::new();
    for (file, css) in sheets() {
        for (i, found) in css.match_indices("var(") {
            let rest = css[i + found.len()..].trim_start();
            let len = name_len(rest);
            let name = &rest[..len];
            if rest[len..].trim_start().starts_with(')') && !defined.contains(name) {
                missing.push(format!("{file}: {name}"));
            }
        }
    }
    assert!(missing.is_empty(), "undefined variables: {missing:#?}");
}

/// Selectors that drop the outline while the ring is drawn by another rule:
/// `(selector that removes it, rule that draws the ring)`.
const RING_ELSEWHERE: &[(&str, &str)] = &[
    // The composer box shows the ring for the textarea inside it.
    (
        ".composer-wrap .composer .composer-input",
        ".composer-wrap .composer:focus-within",
    ),
    // The search box wraps a borderless input.
    (".mail-search-input:focus", ".mail-search-box:focus-within"),
    // The recipient box is highlighted while its input has focus.
    (".rcpt-input:focus-visible", ".rcpt-field.focused .rcpt-box"),
    // The active row has its own fill; keyboard focus still gets an outline.
    (".palette-item.active", ".palette-item:focus-visible"),
];

/// A lone class has the same weight as the shared `:focus-visible` ring in
/// ux.css, which loads last and therefore still draws.
fn shared_ring_wins(selector: &str) -> bool {
    selector.split(',').map(str::trim).all(|s| {
        s.strip_prefix('.')
            .is_some_and(|class| name_len(class) == class.len())
    })
}

fn draws_ring(body: &str) -> bool {
    body.split(';')
        .filter_map(|d| d.split_once(':'))
        .any(|(p, v)| matches!(p.trim(), "box-shadow" | "border-color") && v.trim() != "none")
}

#[test]
fn removed_outlines_have_a_replacement() {
    assert!(
        rules(&sheet("ux.css"))
            .iter()
            .any(|(s, b)| s.ends_with("):focus-visible") && b.contains("var(--focus-ring)")),
        "the shared focus ring in ux.css is gone"
    );
    let all: Vec<_> = sheets().iter().flat_map(|(_, css)| rules(css)).collect();
    let mut bare = Vec::new();
    for (file, css) in sheets() {
        for (selector, body) in rules(&css) {
            let removes = body.split(';').any(|d| {
                d.split_once(':')
                    .is_some_and(|(p, v)| p.trim() == "outline" && matches!(v.trim(), "none" | "0"))
            });
            if !removes || draws_ring(&body) || shared_ring_wins(&selector) {
                continue;
            }
            let elsewhere = RING_ELSEWHERE.iter().any(|(from, ring)| {
                selector.starts_with(from)
                    && all
                        .iter()
                        .any(|(s, b)| s.contains(ring) && (draws_ring(b) || b.contains("outline:")))
            });
            if !elsewhere {
                bare.push(format!("{file}: {selector}"));
            }
        }
    }
    assert!(bare.is_empty(), "no visible focus: {bare:#?}");
}

type Rgb = [f64; 3];

fn hex(value: &str) -> Option<Rgb> {
    let h = value.trim().strip_prefix('#')?;
    let channel = |i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok().map(f64::from);
    Some([channel(0)?, channel(2)?, channel(4)?])
}

fn mix(top: Rgb, under: Rgb, alpha: f64) -> Rgb {
    std::array::from_fn(|i| top[i] * alpha + under[i] * (1.0 - alpha))
}

fn contrast(a: Rgb, b: Rgb) -> f64 {
    let luminance = |c: Rgb| {
        let [r, g, b] = c.map(|v| {
            let v = v / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

struct Theme {
    name: &'static str,
    tokens: BTreeMap<String, String>,
}

impl Theme {
    fn load(name: &'static str) -> Self {
        let marker = format!("[data-theme=\"{name}\"]");
        let (_, body) = rules(&sheet("app.css"))
            .into_iter()
            .find(|(s, b)| s.ends_with(&marker) && b.contains("--bg:"))
            .expect("theme token block");
        let mut tokens = BTreeMap::new();
        // `--on-accent` is shared and lives in the first `:root` block.
        tokens.insert("--on-accent".to_string(), "#ffffff".to_string());
        for (p, v) in body.split(';').filter_map(|d| d.split_once(':')) {
            tokens.insert(p.trim().to_string(), v.trim().to_string());
        }
        Self { name, tokens }
    }

    fn color(&self, token: &str) -> Rgb {
        hex(&self.tokens[token]).unwrap_or_else(|| panic!("{token} is not a hex colour"))
    }

    /// An `rgba()` tint painted over an opaque colour.
    fn tint(&self, token: &str, under: Rgb) -> Rgb {
        let parts: Vec<f64> = self.tokens[token]
            .trim_start_matches("rgba(")
            .trim_end_matches(')')
            .split(',')
            .map(|p| p.trim().parse().expect("rgba number"))
            .collect();
        mix([parts[0], parts[1], parts[2]], under, parts[3])
    }

    fn check(&self, what: &str, text: Rgb, back: Rgb, failed: &mut Vec<String>) {
        let ratio = contrast(text, back);
        if ratio < 4.5 {
            failed.push(format!("{} {what}: {ratio:.2}", self.name));
        }
    }
}

const THEMES: [&str; 2] = ["light", "dark"];

#[test]
fn text_pairs_reach_four_point_five_to_one() {
    let mut failed = Vec::new();
    for theme in THEMES.map(Theme::load) {
        for plane in ["--bg", "--surface", "--surface-2"] {
            let back = theme.color(plane);
            for text in [
                "--label-1",
                "--label-2",
                "--label-3",
                "--accent-ink",
                "--accent-2",
                "--ok",
                "--warn",
                "--danger",
            ] {
                theme.check(
                    &format!("{text} on {plane}"),
                    theme.color(text),
                    back,
                    &mut failed,
                );
            }
        }
        // Chips: the status word on its own soft tint, on cards and the page.
        for plane in ["--bg", "--surface"] {
            for text in ["--ok", "--warn", "--danger"] {
                let back = theme.tint(&format!("{text}-soft"), theme.color(plane));
                let what = format!("{text} chip on {plane}");
                theme.check(&what, theme.color(text), back, &mut failed);
            }
        }
        for text in ["--tok-kw", "--tok-str", "--tok-com", "--tok-num"] {
            theme.check(
                text,
                theme.color(text),
                theme.color("--code-bg"),
                &mut failed,
            );
        }
        let on = theme.color("--on-accent");
        theme.check("on accent", on, theme.color("--accent"), &mut failed);
    }
    assert!(failed.is_empty(), "low contrast: {failed:#?}");
}

#[test]
fn status_pills_reach_four_point_five_to_one() {
    let system = rules(&sheet("system.css"));
    let pills = [
        ".risk-pill-critical",
        ".risk-pill-elevated",
        ".risk-pill-standard",
        ".badge-304",
        ".eval-status-pass",
        ".eval-status-fail",
        ".eval-status-idle",
    ];
    let mut failed = Vec::new();
    for theme in THEMES.map(Theme::load) {
        for pill in pills {
            let (_, body) = system.iter().find(|(s, _)| s == pill).expect(pill);
            let value = |property: &str| {
                body.split(';')
                    .filter_map(|d| d.split_once(':'))
                    .find(|(p, _)| p.trim() == property)
                    .map(|(_, v)| v.trim().to_string())
                    .expect(property)
            };
            let token = |v: &str| {
                let v = v
                    .trim()
                    .strip_prefix("var(")
                    .expect("pill colours use tokens");
                theme.color(&v[..name_len(v)])
            };
            let background = value("background");
            let back = match background.strip_prefix("color-mix(in srgb, ") {
                Some(mixed) => {
                    let (top, under) = mixed.split_once(", ").expect("two colours");
                    let (top, share) = top.rsplit_once(' ').expect("a percentage");
                    let share: f64 = share.trim_end_matches('%').parse().expect("number");
                    mix(token(top), token(under), share / 100.0)
                }
                None => token(&background),
            };
            theme.check(pill, token(&value("color")), back, &mut failed);
        }
    }
    assert!(failed.is_empty(), "low contrast: {failed:#?}");
}

#[test]
fn font_sizes_follow_the_text_size_preference() {
    // The data-text preference works by redefining the --fs-* tokens, so a
    // literal px/rem font-size ignores it. Sizes must come from the tokens,
    // directly or through calc().
    let mut bad = Vec::new();
    for (file, css) in sheets() {
        for (selector, body) in rules(&css) {
            for declaration in body.split(';') {
                let Some((property, value)) = declaration.split_once(':') else {
                    continue;
                };
                if property.trim() != "font-size" {
                    continue;
                }
                let value = value.trim();
                let literal = ["px", "rem"].iter().any(|unit| {
                    value
                        .strip_suffix(unit)
                        .is_some_and(|number| number.trim().parse::<f64>().is_ok())
                });
                if literal && value != "0" {
                    bad.push(format!("{file}: {selector} {{ font-size: {value} }}"));
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "font sizes that ignore the text-size preference: {bad:#?}"
    );
}
