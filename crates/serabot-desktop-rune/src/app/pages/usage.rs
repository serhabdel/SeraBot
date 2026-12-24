//! Usage page.

use rune::{Cx, El};
use rune_kit::Kit;

use crate::app::{App, Scene, widgets};

#[derive(Default)]
pub struct State {}

pub const SCENES: &[Scene] = &[];

pub fn view(_s: &App, k: &Kit, _cx: &mut Cx<App>, _layer: &mut Vec<El>) -> El {
    widgets::page(k, "Usage", "", vec![])
}
