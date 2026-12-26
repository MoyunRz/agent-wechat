//! Global search across saved contacts, loaded groups and daemon messages.

use super::*;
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
            return i18n::t("WeCom customer service");
        }
    }
    let name = thread.display_name.as_deref().map(str::trim).unwrap_or("");
    if !name.is_empty() {
        name.to_owned()
    } else if !thread.id.is_empty() {
        thread.id.clone()
    } else {
        i18n::t("Untitled chat")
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
            self.search.error = Some(i18n::t("Sign in to search"));
            cx.notify();
            return;
        };
        if !self.state.is_signed_in() {
            self.search.error = Some(i18n::t("Sign in to search"));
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
                        this.search.error =
                            Some(trf!("Search failed: {}", user_error_detail(&error)));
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

        let result_section = |heading: String, rows: Vec<AnyElement>| -> AnyElement {
            v_flex()
                .gap(px(2.))
                .when(!rows.is_empty(), |this| {
                    this.child(
                        div()
                            .px(px(8.))
                            .pt(px(8.))
                            .pb(px(2.))
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::muted_soft())
                            .child(heading),
                    )
                })
                .children(rows)
                .into_any_element()
        };

        let contact_rows: Vec<AnyElement> = contacts
            .into_iter()
            .map(|contact| {
                let name = super::contacts_ui::contact_name(&contact);
                let peer = super::contacts_ui::contact_peer(&contact);
                let key = GlobalSearchHit::Contact(contact.clone()).id();
                let label = if name == peer {
                    name
                } else {
                    format!("{name} · {peer}")
                };
                SearchResultRow::new(
                    SharedString::from(format!("global-contact-{key}")),
                    label,
                    IconName::ContactRound,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.activate_global_search_hit(GlobalSearchHit::Contact(contact.clone()), cx)
                }))
                .into_any_element()
            })
            .collect();

        let group_rows: Vec<AnyElement> = groups
            .into_iter()
            .map(|thread| {
                let label = thread_name(&thread);
                let key = thread.id.clone();
                SearchResultRow::new(
                    SharedString::from(format!("global-thread-{key}")),
                    label,
                    IconName::Users,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.activate_global_search_hit(GlobalSearchHit::Thread(thread.clone()), cx)
                }))
                .into_any_element()
            })
            .collect();

        let message_rows: Vec<AnyElement> = messages
            .into_iter()
            .map(|message| {
                let label = thread_labels
                    .get(&message.thread_id)
                    .cloned()
                    .unwrap_or_else(|| message.thread_id.clone());
                let body = snippet(message.body.as_deref().unwrap_or(""));
                let key = message.id.clone();
                SearchResultRow::new(
                    SharedString::from(format!("global-message-{key}")),
                    format!("{label}: {body}"),
                    IconName::MessageCircle,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.activate_global_search_hit(GlobalSearchHit::Message(message.clone()), cx)
                }))
                .into_any_element()
            })
            .collect();

        let empty =
            !query.is_empty() && !loading && contacts_empty && groups_empty && messages_empty;

        let panel = v_flex()
            .id("global-search-panel")
            .occlude()
            .w(px(600.))
            .max_h(px(560.))
            .rounded(px(16.))
            .border_1()
            .border_color(theme::border_strong())
            .bg(theme::panel_elevated())
            .overflow_hidden()
            .child(
                h_flex()
                    .px(px(14.))
                    .py(px(10.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        Icon::new(IconName::Search)
                            .size(px(16.))
                            .text_color(theme::muted_soft()),
                    )
                    .child(
                        Input::new(&self.global_search_input)
                            .appearance(false)
                            .bordered(false)
                            .flex_1(),
                    )
                    .when(loading, |this| {
                        this.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme::muted_soft())
                                .child(i18n::t("Searching…")),
                        )
                    })
                    .child(
                        Button::new("global-search-close")
                            .icon(IconName::X)
                            .ghost()
                            .size(px(28.))
                            .rounded(px(8.))
                            .text_color(theme::muted())
                            .on_click(cx.listener(|this, _, _, cx| this.close_global_search(cx))),
                    ),
            )
            .when_some(error, |this, error| {
                this.child(
                    div()
                        .px(px(14.))
                        .py(px(8.))
                        .text_size(px(12.))
                        .text_color(theme::danger_text())
                        .child(error),
                )
            })
            .child(
                v_flex()
                    .id("global-search-results")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .p(px(6.))
                    .when(query.is_empty(), |this| {
                        this.child(
                            div()
                                .px(px(12.))
                                .py(px(18.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(i18n::t("Search contacts, group chats and messages. Enter opens the first result.")),
                        )
                    })
                    .when(empty, |this| {
                        this.child(
                            div()
                                .px(px(12.))
                                .py(px(18.))
                                .text_size(px(12.5))
                                .text_color(theme::muted())
                                .child(i18n::t("No matches. Press Enter to open a chat with this ID.")),
                        )
                    })
                    .child(result_section(trf!("Contacts · {}", contact_rows.len()), contact_rows))
                    .child(result_section(trf!("Groups · {}", group_rows.len()), group_rows))
                    .child(result_section(trf!("Messages · {}", message_rows.len()), message_rows))
                    .when(loading && query.is_empty(), |this| {
                        this.child(
                            div()
                                .px(px(12.))
                                .py(px(18.))
                                .text_size(px(12.))
                                .text_color(theme::muted())
                                .child(i18n::t("Searching contacts and messages…")),
                        )
                    }),
            );

        div()
            .id("global-search-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(84.))
            .bg(theme::with_alpha(0x000000, 0.45))
            .on_click(cx.listener(|this, _, _, cx| this.close_global_search(cx)))
            .child(
                div()
                    .id("global-search-dialog")
                    .occlude()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(panel),
            )
    }
}

type ClickListener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// A compact search-result row: icon, label, hover highlight.
struct SearchResultRow {
    id: SharedString,
    label: SharedString,
    icon: IconName,
    on_click: Option<ClickListener>,
}

impl SearchResultRow {
    fn new(id: SharedString, label: impl Into<SharedString>, icon: IconName) -> Self {
        Self {
            id,
            label: label.into(),
            icon,
            on_click: None,
        }
    }

    fn on_click(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }
}

impl IntoElement for SearchResultRow {
    type Element = AnyElement;

    fn into_element(self) -> Self::Element {
        let mut row = h_flex()
            .id(self.id)
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .gap(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::panel_hover()))
            .text_size(px(12.5))
            .text_color(theme::text_soft())
            .child(
                Icon::new(self.icon)
                    .size(px(14.))
                    .text_color(theme::muted_soft()),
            )
            .child(div().flex_1().min_w(px(0.)).truncate().child(self.label));
        if let Some(listener) = self.on_click {
            row = row.on_click(move |event, window, cx| listener(event, window, cx));
        }
        row.into_any_element()
    }
}
