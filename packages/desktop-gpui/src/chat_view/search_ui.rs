//! Global search across saved contacts, loaded groups and daemon messages.

use super::*;
use gpui_kit::component::label::Label;
use wechat_hub_client::models::{Contact, Message, Thread};

const GLOBAL_SEARCH_LIMIT: usize = 20;

#[derive(Clone, Debug)]
pub(super) enum GlobalSearchHit {
    Contact(Contact),
    Thread(Thread),
    Message(Message),
}

impl GlobalSearchHit {
    pub(super) fn id(&self) -> String {
        match self {
            Self::Contact(contact) => {
                let username = contact.username.trim();
                if username.is_empty() {
                    contact.id.clone()
                } else {
                    username.to_owned()
                }
            }
            Self::Thread(thread) => thread.id.clone(),
            Self::Message(message) => message.id.clone(),
        }
    }
}

#[derive(Default)]
pub(super) struct GlobalSearchState {
    pub open: bool,
    pub search_seq: u64,
    pub contacts: Vec<Contact>,
    pub messages: Vec<Message>,
    pub loading: bool,
    pub error: Option<String>,
    pub active_index: usize,
    pub input_reset: bool,
}

pub(super) fn thread_name(thread: &Thread) -> String {
    let peer = thread
        .peer_id
        .as_deref()
        .unwrap_or(thread.id.as_str())
        .trim();
    if peer.ends_with("@openim") {
        let name = thread.display_name.as_deref().map(str::trim).unwrap_or("");
        if name.is_empty() || name == peer {
            return "WeCom customer service".into();
        }
    }
    let name = thread.display_name.as_deref().map(str::trim).unwrap_or("");
    if !name.is_empty() {
        name.to_owned()
    } else if !thread.id.is_empty() {
        thread.id.clone()
    } else {
        "Untitled chat".into()
    }
}

fn snippet(text: &str) -> String {
    let trimmed = text.trim().replace('\n', " ");
    trimmed.chars().take(80).collect()
}

impl ChatView {
    pub(super) fn open_global_search(&mut self, cx: &mut Context<Self>) {
        self.search.open = true;
        self.search.search_seq = self.search.search_seq.wrapping_add(1);
        self.search.contacts.clear();
        self.search.messages.clear();
        self.search.error = None;
        self.search.loading = false;
        self.search.active_index = 0;
        self.search.input_reset = true;
        self.trace(serde_json::json!({ "event": "search.global.open" }));
        cx.notify();
    }

    pub(super) fn close_global_search(&mut self, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.search_seq = self.search.search_seq.wrapping_add(1);
        self.search.input_reset = true;
        cx.notify();
    }

    pub(super) fn toggle_global_search(&mut self, cx: &mut Context<Self>) {
        if self.search.open {
            self.close_global_search(cx);
        } else {
            self.open_global_search(cx);
        }
    }

    pub(super) fn global_search_changed(&mut self, cx: &mut Context<Self>) {
        self.search.search_seq = self.search.search_seq.wrapping_add(1);
        let seq = self.search.search_seq;
        cx.spawn(async move |this, cx| {
            smol::Timer::after(Duration::from_millis(300)).await;
            let _ = this.update(cx, |this, cx| {
                if this.search.search_seq == seq && this.search.open {
                    this.run_global_search(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn run_global_search(&mut self, cx: &mut Context<Self>) {
        let query = self.global_search_input.read(cx).value().trim().to_owned();
        if query.is_empty() {
            self.search.contacts.clear();
            self.search.messages.clear();
            self.search.error = None;
            self.search.loading = false;
            self.search.active_index = 0;
            cx.notify();
            return;
        }
        let (Some(hub), Some(account)) = (self.hub.clone(), self.state.account.clone()) else {
            self.search.error = Some("Sign in to search".into());
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.search.error = Some("Sign in to search".into());
            cx.notify();
            return;
        }
        self.search.search_seq = self.search.search_seq.wrapping_add(1);
        let seq = self.search.search_seq;
        self.search.loading = true;
        self.search.error = None;
        let query_bg = query.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let contact_page =
                        hub.list_contacts(&account, &query_bg, GLOBAL_SEARCH_LIMIT as u32, None)?;
                    let message_page =
                        hub.search_messages(&account, &query_bg, GLOBAL_SEARCH_LIMIT as u32, None)?;
                    Ok::<_, anyhow::Error>((contact_page.items, message_page.items))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if seq != this.search.search_seq {
                    return;
                }
                this.search.loading = false;
                match result {
                    Ok((contacts, messages)) => {
                        this.search.contacts = contacts;
                        this.search.messages = messages;
                        this.search.active_index = 0;
                        this.trace(serde_json::json!({
                            "event": "search.global",
                            "contacts": this.search.contacts.len(),
                            "messages": this.search.messages.len(),
                        }));
                    }
                    Err(error) => {
                        this.search.contacts.clear();
                        this.search.messages.clear();
                        this.search.error = Some(format!("Search failed: {error:#}"));
                        this.trace(serde_json::json!({
                            "event": "search.global.error",
                            "error": format!("{error:#}"),
                        }));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn global_search_hits(&self, cx: &Context<Self>) -> Vec<GlobalSearchHit> {
        let query = self
            .global_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        if query.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for contact in &self.search.contacts {
            hits.push(GlobalSearchHit::Contact(contact.clone()));
        }
        for thread in &self.state.threads {
            if thread.kind == "group"
                && (thread_name(thread).to_lowercase().contains(&query)
                    || thread.id.to_lowercase().contains(&query))
            {
                hits.push(GlobalSearchHit::Thread(thread.clone()));
            }
            if hits.len() >= GLOBAL_SEARCH_LIMIT * 3 {
                break;
            }
        }
        for message in &self.search.messages {
            hits.push(GlobalSearchHit::Message(message.clone()));
        }
        hits
    }

    pub(super) fn activate_global_search_first(&mut self, cx: &mut Context<Self>) {
        let hits = self.global_search_hits(cx);
        if let Some(hit) = hits.into_iter().next() {
            self.activate_global_search_hit(hit, cx);
        } else {
            let query = self.global_search_input.read(cx).value().trim().to_owned();
            if !query.is_empty() {
                self.close_global_search(cx);
                self.start_chat_by_id(&query, cx);
            }
        }
    }

    pub(super) fn activate_global_search_hit(
        &mut self,
        hit: GlobalSearchHit,
        cx: &mut Context<Self>,
    ) {
        self.close_global_search(cx);
        match hit {
            GlobalSearchHit::Contact(contact) => self.start_chat_with_contact(&contact, cx),
            GlobalSearchHit::Thread(thread) => self.start_chat_by_id(&thread.id, cx),
            GlobalSearchHit::Message(message) => self.start_chat_by_id(&message.thread_id, cx),
        }
    }

    pub(super) fn sync_pending_search_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.input_reset {
            self.search.input_reset = false;
            self.global_search_input.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
    }

    pub(super) fn render_global_search(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let query = self
            .global_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let loading = self.search.loading;
        let error = self.search.error.clone();
        let contacts = self.search.contacts.clone();
        let messages = self.search.messages.clone();
        let groups: Vec<Thread> = if query.is_empty() {
            Vec::new()
        } else {
            self.state
                .threads
                .iter()
                .filter(|thread| thread.kind == "group")
                .filter(|thread| {
                    thread_name(thread).to_lowercase().contains(&query)
                        || thread.id.to_lowercase().contains(&query)
                })
                .take(GLOBAL_SEARCH_LIMIT)
                .cloned()
                .collect()
        };
        let contacts_empty = contacts.is_empty();
        let groups_empty = groups.is_empty();
        let messages_empty = messages.is_empty();
        let thread_labels: HashMap<String, String> = self
            .state
            .threads
            .iter()
            .map(|thread| (thread.id.clone(), thread_name(thread)))
            .collect();

        div()
            .p_3()
            .border_b_1()
            .border_color(colors.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_lg().child(Label::new("Global search")))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(
                                        "Search contacts, group chats and messages. Enter opens the first result.",
                                    )),
                            ),
                    )
                    .child(
                        Button::new("global-search-close")
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| this.close_global_search(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(Input::new(&self.global_search_input).flex_1())
                    .when(loading, |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new("Searching…")),
                        )
                    }),
            )
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(0xdc2626))
                        .child(Label::new(error)),
                )
            })
            .child(
                div()
                    .max_h(px(220.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(!contacts.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(format!("Contacts · {}", contacts.len()))),
                        )
                    })
                    .children(contacts.into_iter().map(|contact| {
                        let name = super::contacts_ui::contact_name(&contact);
                        let peer = super::contacts_ui::contact_peer(&contact);
                        let key = GlobalSearchHit::Contact(contact.clone()).id();
                        Button::new(SharedString::from(format!("global-contact-{key}")))
                            .label(if name == peer {
                                name
                            } else {
                                format!("{name} · {peer}")
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.activate_global_search_hit(
                                    GlobalSearchHit::Contact(contact.clone()),
                                    cx,
                                )
                            }))
                    }))
                    .when(!groups.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(format!("Groups · {}", groups.len()))),
                        )
                    })
                    .children(groups.into_iter().map(|thread| {
                        let label = thread_name(&thread);
                        let key = thread.id.clone();
                        Button::new(SharedString::from(format!("global-thread-{key}")))
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.activate_global_search_hit(
                                    GlobalSearchHit::Thread(thread.clone()),
                                    cx,
                                )
                            }))
                    }))
                    .when(!messages.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(Label::new(format!("Messages · {}", messages.len()))),
                        )
                    })
                    .children(messages.into_iter().map(|message| {
                        let label = thread_labels
                            .get(&message.thread_id)
                            .cloned()
                            .unwrap_or_else(|| message.thread_id.clone());
                        let body = snippet(message.body.as_deref().unwrap_or(""));
                        let key = message.id.clone();
                        Button::new(SharedString::from(format!("global-message-{key}")))
                            .label(format!("{label}: {body}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.activate_global_search_hit(
                                    GlobalSearchHit::Message(message.clone()),
                                    cx,
                                )
                            }))
                    }))
                    .when(
                        !query.is_empty()
                            && !loading
                            && contacts_empty
                            && groups_empty
                            && messages_empty,
                        |this| {
                            this.child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(Label::new(
                                        "No matches. Press Enter to open a chat with this ID.",
                                    )),
                            )
                        },
                    ),
            )
    }
}
