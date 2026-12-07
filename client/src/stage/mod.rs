//! Stages: the state of the stage the user is in and the stages followed users announce,
//! the stage page with its landing and its room, the indicator shown on other pages and
//! the live stage cards.

mod indicator;
mod live;
mod model;
#[cfg(test)]
mod tests;
mod view;

pub use indicator::StageIndicator;
pub use live::{live_cards, live_panel};
pub use model::{LiveStage, StageModel};
pub use view::StageView;
