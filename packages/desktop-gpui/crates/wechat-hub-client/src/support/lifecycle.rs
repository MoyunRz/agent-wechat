//! Support automation lifecycle: one per-account background worker that owns
//! the direct-chat executor, the group automation and the friend-request
//! scanner, and receives wake/recheck/stop commands from the UI and the SSE
//! event loop.
//!
//! The GPUI app is a single desktop process, so the browser frontend's
//! leader-election layer is not needed: this worker is the only executor.

use super::ai_config_gate::SupportAiGateCache;
use super::auto::{PendingIncoming, SupportAuto, SupportChangeHook, SupportHub};
use super::friend_auto::{FRIEND_AUTO_POLL_INTERVAL_MS, FriendAuto};
use super::group_auto::GroupAuto;
use super::store::SupportStore;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

/// Commands sent from the UI or event stream to the worker.
#[derive(Clone, Debug)]
pub enum SupportCommand {
    /// A fresh incoming direct message for a marked support chat.
    Incoming(PendingIncoming),
    /// A fresh incoming group message; `GroupAuto` decides eligibility.
    GroupIncoming {
        group_id: String,
        thread_name: String,
        message_id: String,
        at: Option<i64>,
    },
    /// A human sent a message in a group (origin not `local_send`, not own).
    GroupHumanSend { group_id: String, at: Option<i64> },
    /// A committed local send id was attached to a pending send (`send.updated`).
    SendUpdate {
        intent_id: String,
        client_id: String,
        local_message_id: String,
    },
    /// Every SSE frame (including keep-alives) is a wake source for due deadlines.
    Wake,
    /// Rules were saved: refresh the friend scanner and re-check AI waiting.
    RulesChanged,
    /// The account's AI configuration changed.
    AiConfigChanged,
}

/// Handle to one account's automation worker.
#[derive(Clone)]
pub struct SupportAutomation {
    sender: smol::channel::Sender<SupportCommand>,
    stop: Arc<AtomicBool>,
    account: String,
}

impl SupportAutomation {
    /// Starts the worker for one account plus the friend-request poll thread.
    ///
    /// `gates` is the same cache the UI reads and refreshes, so an AI settings
    /// change is seen by the worker without a second HTTP read.
    pub fn start(
        account: impl Into<String>,
        hub_trait: Arc<dyn SupportHub>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
    ) -> Self {
        Self::start_with_hook(account, hub_trait, store, gates, None)
    }

    /// Starts the worker and calls `on_change` whenever a command or due
    /// pipeline may have changed the account's support documents.
    pub fn start_with_hook(
        account: impl Into<String>,
        hub_trait: Arc<dyn SupportHub>,
        store: SupportStore,
        gates: Arc<SupportAiGateCache>,
        on_change: Option<SupportChangeHook>,
    ) -> Self {
        let account = account.into();
        // Prime the AI gate before any arrival asks; a failed read keeps the
        // gate closed until the next refresh.
        match hub_trait.get_ai_config() {
            Ok(config) => {
                gates.refresh(&account, Some(&config));
            }
            Err(_) => {
                gates.refresh(&account, None);
            }
        }
        let auto = SupportAuto::with_hook(
            account.clone(),
            store.clone(),
            gates.clone(),
            hub_trait.clone(),
            on_change.clone(),
        );
        let groups = GroupAuto::new(
            account.clone(),
            store.clone(),
            gates.clone(),
            hub_trait.clone(),
        );
        let friends = FriendAuto::new(account.clone(), store.clone(), hub_trait);

        let (sender, receiver) = smol::channel::unbounded::<SupportCommand>();
        let stop = Arc::new(AtomicBool::new(false));

        let worker_auto = auto;
        let worker_groups = groups;
        let worker_account = account.clone();
        let worker_stop = stop.clone();
        let worker_store = store.clone();
        let worker_friends = friends.clone();
        let worker_hook = on_change.clone();
        std::thread::Builder::new()
            .name(format!("support-auto-{worker_account}"))
            .spawn(move || {
                while !worker_stop.load(Ordering::Relaxed) {
                    let command = match receiver.recv_blocking() {
                        Ok(command) => command,
                        Err(_) => break,
                    };
                    let notify = !matches!(&command, SupportCommand::Wake);
                    match command {
                        SupportCommand::Incoming(incoming) => {
                            worker_auto.note_incoming(incoming);
                        }
                        SupportCommand::GroupIncoming {
                            group_id,
                            thread_name,
                            message_id,
                            at,
                        } => {
                            worker_groups.evaluate_incoming(
                                &group_id,
                                &thread_name,
                                &message_id,
                                at,
                            );
                        }
                        SupportCommand::GroupHumanSend { group_id, at } => {
                            worker_groups.note_human_send(&group_id, at);
                        }
                        SupportCommand::SendUpdate {
                            intent_id,
                            client_id,
                            local_message_id,
                        } => {
                            super::group_auto::note_send_update(
                                &worker_store,
                                &worker_account,
                                &intent_id,
                                &client_id,
                                &local_message_id,
                            );
                        }
                        SupportCommand::Wake => worker_auto.wake(),
                        SupportCommand::RulesChanged => {
                            worker_auto.recheck_waiting();
                            let doc =
                                super::rules::load_support_rules(&worker_store, &worker_account);
                            worker_friends.on_rules_changed(&doc);
                        }
                        SupportCommand::AiConfigChanged => {
                            // The worker re-reads through the live client on the
                            // next wake; shared gates are refreshed by the UI
                            // caller before this command is sent.
                            worker_auto.recheck_waiting();
                        }
                    }
                    if notify && let Some(on_change) = &worker_hook {
                        on_change();
                    }
                }
                worker_auto.stop();
                worker_friends.stop();
            })
            .ok();

        // Friend requests are scanned on a fixed interval while the account is
        // active (20 s), the same cadence the browser timer uses.
        let friend_stop = stop.clone();
        let friend_scan = friends;
        let friend_hook = on_change;
        std::thread::Builder::new()
            .name(format!("support-friends-{account}"))
            .spawn(move || {
                while !friend_stop.load(Ordering::Relaxed) {
                    friend_scan.poll();
                    if let Some(on_change) = &friend_hook {
                        on_change();
                    }
                    let mut slept = 0u64;
                    while slept < FRIEND_AUTO_POLL_INTERVAL_MS
                        && !friend_stop.load(Ordering::Relaxed)
                    {
                        std::thread::sleep(Duration::from_millis(200));
                        slept += 200;
                    }
                }
            })
            .ok();

        Self {
            sender,
            stop,
            account,
        }
    }

    /// Send a command; returns false when the worker has stopped.
    pub fn send(&self, command: SupportCommand) -> bool {
        self.sender.try_send(command).is_ok()
    }

    pub fn account(&self) -> &str {
        &self.account
    }

    /// Stop the worker and its polling threads.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.sender.close();
    }
}

#[cfg(test)]
mod tests;
