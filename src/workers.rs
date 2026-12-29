mod build;
mod craft;
mod maps;
mod price;
mod profit_verify;
mod ui_actions;

#[cfg(test)]
mod tests;

pub(crate) use build::spawn_doctor_worker;
pub(crate) use craft::{
    DaemonCraftState, DaemonWallet, attach_base_craft_hint, ensure_wallet_loaded,
    spawn_craft_worker,
};
#[cfg(test)]
pub(crate) use maps::ensure_map_session_loaded;
pub(crate) use maps::{
    DaemonMapSession, record_session_drop_ex, spawn_map_session_poller, valuable_drop_ex,
};
#[cfg(test)]
pub(crate) use price::{
    ActivePriceState, PriceJob, check_price_superseded, drain_latest_price_job,
};
pub(crate) use price::{PriceDispatcher, spawn_price_worker};
pub(crate) use profit_verify::spawn_profit_verify_worker;
pub(crate) use ui_actions::spawn_ui_action_worker;

pub(crate) fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unexpected worker panic".to_string()
    }
}
