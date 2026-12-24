//! The shared line-icon set, taken from the Dioxus app (24-unit grid, 1.8 stroke).

use rune::Icon;

pub static CHAT: Icon = Icon {
    name: "sb-chat",
    view: 24.0,
    body: r#"<path d="M4 5h16v11H8l-4 4V5z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CODE: Icon = Icon {
    name: "sb-code",
    view: 24.0,
    body: r#"<path d="M8 7l-5 5 5 5M16 7l5 5-5 5M14 4l-4 16" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static SEARCH: Icon = Icon {
    name: "sb-search",
    view: 24.0,
    body: r#"<path d="M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14zM20 20l-4-4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static PLUS: Icon = Icon {
    name: "sb-plus",
    view: 24.0,
    body: r#"<path d="M12 5v14M5 12h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static SEND: Icon = Icon {
    name: "sb-send",
    view: 24.0,
    body: r#"<path d="M4 12l16-8-6 16-2-6-8-2z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static COPY: Icon = Icon {
    name: "sb-copy",
    view: 24.0,
    body: r#"<path d="M9 9h10v10H9zM5 15V5h10" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static ARROW_DOWN: Icon = Icon {
    name: "sb-arrow-down",
    view: 24.0,
    body: r#"<path d="M12 5v14M6 13l6 6 6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static STOP: Icon = Icon {
    name: "sb-stop",
    view: 24.0,
    body: r#"<path d="M7 7h10v10H7z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static MIC: Icon = Icon {
    name: "sb-mic",
    view: 24.0,
    body: r#"<path d="M12 3a3 3 0 0 1 3 3v6a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static PAPERCLIP: Icon = Icon {
    name: "sb-paperclip",
    view: 24.0,
    body: r#"<path d="M20 11l-8.5 8.5a5 5 0 0 1-7-7L13 4a3.5 3.5 0 0 1 5 5l-8.5 8.5a2 2 0 0 1-3-3L15 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static IMAGE: Icon = Icon {
    name: "sb-image",
    view: 24.0,
    body: r#"<path d="M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4M9 9.5a1 1 0 1 1-2 0 1 1 0 0 1 2 0z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static SETTINGS: Icon = Icon {
    name: "sb-settings",
    view: 24.0,
    body: r#"<path d="M12 15a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM12.2 2h-.4a2 2 0 0 0-2 2v.2a2 2 0 0 1-1 1.7l-.4.3a2 2 0 0 1-2 0l-.2-.1a2 2 0 0 0-2.7.7l-.2.4a2 2 0 0 0 .7 2.7l.2.1a2 2 0 0 1 1 1.7v.5a2 2 0 0 1-1 1.7l-.2.1a2 2 0 0 0-.7 2.7l.2.4a2 2 0 0 0 2.7.7l.2-.1a2 2 0 0 1 2 0l.4.3a2 2 0 0 1 1 1.7v.2a2 2 0 0 0 2 2h.4a2 2 0 0 0 2-2v-.2a2 2 0 0 1 1-1.7l.4-.3a2 2 0 0 1 2 0l.2.1a2 2 0 0 0 2.7-.7l.2-.4a2 2 0 0 0-.7-2.7l-.2-.1a2 2 0 0 1-1-1.7v-.5a2 2 0 0 1 1-1.7l.2-.1a2 2 0 0 0 .7-2.7l-.2-.4a2 2 0 0 0-2.7-.7l-.2.1a2 2 0 0 1-2 0l-.4-.3a2 2 0 0 1-1-1.7V4a2 2 0 0 0-2-2z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static USERS: Icon = Icon {
    name: "sb-users",
    view: 24.0,
    body: r#"<path d="M9 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6zM3 19a6 6 0 0 1 12 0M17 11a3 3 0 0 0 0-6M16 14a5 5 0 0 1 5 5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static ROBOT: Icon = Icon {
    name: "sb-robot",
    view: 24.0,
    body: r#"<path d="M7 8h10a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2zM12 4v4M9 13h.01M15 13h.01" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CHECK: Icon = Icon {
    name: "sb-check",
    view: 24.0,
    body: r#"<path d="M5 13l4 4 10-10" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static STAR: Icon = Icon {
    name: "sb-star",
    view: 24.0,
    body: r#"<path d="M12 3l2.7 5.6 6.1.9-4.4 4.3 1 6.1L12 17l-5.4 2.9 1-6.1L3.2 9.5l6.1-.9L12 3z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static X: Icon = Icon {
    name: "sb-x",
    view: 24.0,
    body: r#"<path d="M6 6l12 12M18 6L6 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CHEVRON_DOWN: Icon = Icon {
    name: "sb-chevron-down",
    view: 24.0,
    body: r#"<path d="M6 9l6 6 6-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CHEVRON_UP: Icon = Icon {
    name: "sb-chevron-up",
    view: 24.0,
    body: r#"<path d="M6 15l6-6 6 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CHEVRON_RIGHT: Icon = Icon {
    name: "sb-chevron-right",
    view: 24.0,
    body: r#"<path d="M9 6l6 6-6 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CHEVRON_LEFT: Icon = Icon {
    name: "sb-chevron-left",
    view: 24.0,
    body: r#"<path d="M15 6l-6 6 6 6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static MAXIMIZE: Icon = Icon {
    name: "sb-maximize",
    view: 24.0,
    body: r#"<path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static MINIMIZE: Icon = Icon {
    name: "sb-minimize",
    view: 24.0,
    body: r#"<path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static UNDO: Icon = Icon {
    name: "sb-undo",
    view: 24.0,
    body: r#"<path d="M9 14l-5-5 5-5M4 9h11a5 5 0 0 1 0 10h-2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static DOTS: Icon = Icon {
    name: "sb-dots",
    view: 24.0,
    body: r#"<path d="M6 12h.01M12 12h.01M18 12h.01" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static SPARKLES: Icon = Icon {
    name: "sb-sparkles",
    view: 24.0,
    body: r#"<path d="M12 3l1.6 4.4L18 9l-4.4 1.6L12 15l-1.6-4.4L6 9l4.4-1.6L12 3zM18 15l.8 2.2L21 18l-2.2.8L18 21l-.8-2.2L15 18l2.2-.8L18 15z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static SHIELD: Icon = Icon {
    name: "sb-shield",
    view: 24.0,
    body: r#"<path d="M12 3l8 3v6c0 5-3.5 8-8 9-4.5-1-8-4-8-9V6l8-3zM9 12l2 2 4-4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static FOLDER: Icon = Icon {
    name: "sb-folder",
    view: 24.0,
    body: r#"<path d="M3 6h6l2 2h10v10H3z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static LIBRARY: Icon = Icon {
    name: "sb-library",
    view: 24.0,
    body: r#"<path d="M4 4h4v16H4zM10 4h4v16h-4zM16 5l4 15M16 5l3.5 13.5M17.2 9h3.4M18 13h3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static UPLOAD: Icon = Icon {
    name: "sb-upload",
    view: 24.0,
    body: r#"<path d="M12 20V6M8 9l4-4 4 4M5 4h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static BOLT: Icon = Icon {
    name: "sb-bolt",
    view: 24.0,
    body: r#"<path d="M13 3L5 14h6l-1 7 8-11h-6l1-7z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static REFRESH: Icon = Icon {
    name: "sb-refresh",
    view: 24.0,
    body: r#"<path d="M4 12a8 8 0 0 1 13.5-5.8L20 8M20 4v4h-4M20 12a8 8 0 0 1-13.5 5.8L4 16M4 20v-4h4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static DOWNLOAD: Icon = Icon {
    name: "sb-download",
    view: 24.0,
    body: r#"<path d="M12 4v10M8 11l4 4 4-4M5 19h14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static EXTERNAL: Icon = Icon {
    name: "sb-external",
    view: 24.0,
    body: r#"<path d="M14 5h5v5M19 5l-8 8M18 14v5H5V6h5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static EDIT: Icon = Icon {
    name: "sb-edit",
    view: 24.0,
    body: r#"<path d="M4 20h4l10-10-4-4L4 16v4zM14 6l4 4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static TRASH: Icon = Icon {
    name: "sb-trash",
    view: 24.0,
    body: r#"<path d="M4 7h16M9 7V5h6v2M6 7l1 13h10l1-13M10 11v6M14 11v6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static MOON: Icon = Icon {
    name: "sb-moon",
    view: 24.0,
    body: r#"<path d="M20 14a8 8 0 1 1-10-10 7 7 0 0 0 10 10z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static SUN: Icon = Icon {
    name: "sb-sun",
    view: 24.0,
    body: r#"<path d="M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8zM12 2v2M12 20v2M2 12h2M20 12h2M5 5l1.5 1.5M17.5 17.5L19 19M19 5l-1.5 1.5M6.5 17.5L5 19" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static LIST: Icon = Icon {
    name: "sb-list",
    view: 24.0,
    body: r#"<path d="M8 6h12M8 12h12M8 18h12M4 6h.01M4 12h.01M4 18h.01" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static GRID: Icon = Icon {
    name: "sb-grid",
    view: 24.0,
    body: r#"<path d="M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static USER: Icon = Icon {
    name: "sb-user",
    view: 24.0,
    body: r#"<path d="M12 12a4 4 0 1 0 0-8 4 4 0 0 0 0 8zM4 20a8 8 0 0 1 16 0" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static THREADS: Icon = Icon {
    name: "sb-threads",
    view: 24.0,
    body: r#"<path d="M4 5h11v9H4zM9 9h11v9H9z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static MEMORY: Icon = Icon {
    name: "sb-memory",
    view: 24.0,
    body: r#"<path d="M12 3c-4 0-7 2-7 5s3 5 7 5 7-2 7-5-3-5-7-5zM5 8v8c0 3 3 5 7 5s7-2 7-5V8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static PROVIDERS: Icon = Icon {
    name: "sb-providers",
    view: 24.0,
    body: r#"<path d="M4 6h16M4 12h16M4 18h10" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static CONNECTORS: Icon = Icon {
    name: "sb-connectors",
    view: 24.0,
    body: r#"<path d="M9 2v6M15 2v6M6 8h12v4a6 6 0 0 1-12 0V8zM12 18v4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static APPROVALS: Icon = Icon {
    name: "sb-approvals",
    view: 24.0,
    body: r#"<path d="M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM8 12l3 3 5-6" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static FLEET: Icon = Icon {
    name: "sb-fleet",
    view: 24.0,
    body: r#"<path d="M4 4h6v6H4zM14 4h6v6h-6zM4 14h6v6H4zM14 14h6v6h-6z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static LOCK: Icon = Icon {
    name: "sb-lock",
    view: 24.0,
    body: r#"<path d="M6 11h12v9H6zM8 11V8a4 4 0 0 1 8 0v3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static USAGE: Icon = Icon {
    name: "sb-usage",
    view: 24.0,
    body: r#"<path d="M5 20V10M12 20V4M19 20v-7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static LOGS: Icon = Icon {
    name: "sb-logs",
    view: 24.0,
    body: r#"<path d="M6 4h9l3 3v13H6zM9 9h6M9 13h6M9 17h4" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static HISTORY: Icon = Icon {
    name: "sb-history",
    view: 24.0,
    body: r#"<path d="M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5M12 7v5l3 2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static WORKFLOWS: Icon = Icon {
    name: "sb-workflows",
    view: 24.0,
    body: r#"<path d="M12 8v4l3 2M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static GLOBE: Icon = Icon {
    name: "sb-globe",
    view: 24.0,
    body: r#"<path d="M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM3 12h18M12 3c3 3 3 15 0 18M12 3c-3 3-3 15 0 18" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static PIN: Icon = Icon {
    name: "sb-pin",
    view: 24.0,
    body: r#"<path d="M9 3h6l-1 6 3 3v2H7v-2l3-3-1-6zM12 14v7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static BRANCH: Icon = Icon {
    name: "sb-branch",
    view: 24.0,
    body: r#"<path d="M6 4a2 2 0 1 0 0 4 2 2 0 0 0 0-4zM6 12a2 2 0 1 0 0 4 2 2 0 0 0 0-4zM18 8a2 2 0 1 0 0 4 2 2 0 0 0 0-4zM6 8v4a4 4 0 0 0 4 4h6M16 16l2-2-2-2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static KEY: Icon = Icon {
    name: "sb-key",
    view: 24.0,
    body: r#"<path d="M14.5 9.5a4 4 0 1 1-1.2-2.8L21 14.4V18h-3.6v-2h-2v-2h-2z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static ALERT: Icon = Icon {
    name: "sb-alert",
    view: 24.0,
    body: r#"<path d="M12 4l9 16H3zM12 10v4M12 17v.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static ALERT_CIRCLE: Icon = Icon {
    name: "sb-alert-circle",
    view: 24.0,
    body: r#"<path d="M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18zM12 8v5M12 16v.5" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static EYE: Icon = Icon {
    name: "sb-eye",
    view: 24.0,
    body: r#"<path d="M2 12s4-7 10-7 10 7 10 7-4 7-10 7S2 12 2 12zM12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
pub static EYE_OFF: Icon = Icon {
    name: "sb-eye-off",
    view: 24.0,
    body: r#"<path d="M3 3l18 18M10.6 6.1A9.7 9.7 0 0 1 12 5c6 0 10 7 10 7a17 17 0 0 1-3.2 4M6.6 7.7A16.6 16.6 0 0 0 2 12s4 7 10 7a9.7 9.7 0 0 0 4.1-.9M9.9 9.9a3 3 0 0 0 4.2 4.2" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static PANEL: Icon = Icon {
    name: "sb-panel",
    view: 24.0,
    body: r#"<path d="M4 5h16v14H4zM15 5v14" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
#[allow(dead_code)] // catalog entry for a page not written yet
pub static THEME: Icon = Icon {
    name: "sb-theme",
    view: 24.0,
    body: r#"<path d="M12 4v2M12 18v2M4 12h2M18 12h2M6.3 6.3l1.4 1.4M16.3 16.3l1.4 1.4M17.7 6.3l-1.4 1.4M7.7 16.3l-1.4 1.4M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0z" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};
