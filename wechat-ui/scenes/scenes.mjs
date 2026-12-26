// The scenes the visual review captures: a name, the simulator data it needs, the
// route it opens and what to wait for. Plain data and functions with no browser
// dependency, so listing.mjs can list them without Playwright.
//
// A scene opens `route` (a name from routeTable) with the parameters `target`
// returns, once `setup` has seeded the simulator. `ready` waits for the screen to
// be complete using roles and text; `actions` reaches states no address expresses.
// `beforeCapture` runs after the page has settled and before every screenshot, so
// a scene can set a final scroll position that settling would otherwise undo.
// Screenshots are named `<scene>@<viewport>`, which is how Argos matches them to the
// baseline, so renaming a scene or a viewport shows up as removed plus added. Each
// scene is also captured in every translation as `<scene>@<viewport>@<language>`
// (see capture.spec.mjs); `ready` and `actions` stay in English.
import { ACCOUNT, SPARE } from "./accounts.mjs";
import { desktopBridge, LEFTOVER_HUB_SETTINGS } from "./desktop.mjs";

/** Desktop, phone and compact phone sizes for visual review. */
export const viewports = {
  desktop: { width: 1280, height: 800 },
  narrow: { width: 390, height: 844 },
  compact: { width: 320, height: 700 },
};

/**
 * The browser clock for every scene, a quarter of an hour after the simulator's
 * fixed start (1700000000, 2023-11-14T22:13:20Z). Messages are stamped from the
 * simulator clock, so this makes "today" the day they were sent.
 */
export const FIXED_TIME = "2023-11-14T22:30:00Z";

/** Signs in the account and creates the conversations most scenes show. Returns the identifiers scenes need. */
async function standardWorld(sim) {
  await sim.addAccount(ACCOUNT);
  await sim.signIn(ACCOUNT);
  // Initials of the fallback avatars the UI shows until the hub image arrives.
  // ThreadAvatar.initials() keeps the first character only.
  await sim.warmAvatars(["sim_mei", "sim_daniel"], ["M", "D"]);
  await sim.advance(120);
  await sim.inbound("sim_mei", "Are we still on for lunch tomorrow?");
  await sim.advance(45);
  await sim.inbound("sim_mei", "Yes, noon works. Where should we meet?", { self: true });
  await sim.advance(30);
  await sim.inbound("sim_mei", "I booked the place near the station");
  await sim.advance(20);
  await sim.media("sim_mei", "image");
  await sim.settled("sim_mei", 5);
  await sim.warmPhotos("sim_mei");
  await sim.advance(240);
  await sim.inbound("sim_daniel", "The draft is ready for review");
  await sim.advance(15);
  await sim.inbound("sim_daniel", "I left a few comments in the doc");
  await sim.settled("sim_daniel", 2);
  const group = await sim.createGroup("Weekend trip", ["sim_mei", "sim_daniel"]);
  await sim.advance(60);
  await sim.inbound(group, "Who is driving on Saturday?", { sender: "sim_mei" });
  await sim.advance(25);
  await sim.inbound(group, "I can take my car, it fits four", { sender: "sim_daniel" });
  await sim.advance(40);
  await sim.media(group, "image", { sender: "sim_mei" });
  await sim.settled(group, 4);
  await sim.warmPhotos(group);
  const mei = await sim.messages("sim_mei");
  return {
    mei: "sim_mei",
    daniel: "sim_daniel",
    group,
    booked: mei.find((message) => message.body === "I booked the place near the station").id,
    photo: mei.find((message) => message.type === 3).id,
  };
}

/** A row of the conversation list, found by the conversation's name rather than its preview text. */
const row = (page, name) => page.locator(".thread-item").filter({ has: page.getByText(name, { exact: true }) });
/** A row of the contact list, found by the contact's display name. */
const contactRow = (page, name) => page.locator(".contact-row").filter({ has: page.getByText(name, { exact: true }) });
/**
 * The sign-in code is random on every run; the countdown beside it is not. Masks
 * select by class, not text, so they also apply to the translated captures.
 */
const qr = (page) => [page.locator(".qr-frame img")];

/**
 * `standardWorld` plus the signed-in account's own username. The member
 * directory marks the row of the account itself by that username.
 */
async function groupMemberWorld(sim) {
  const world = await standardWorld(sim);
  const account = await sim.client.account(ACCOUNT.id);
  return { ...world, ownUsername: typeof account.ownUsername === "string" ? account.ownUsername : null };
}

/**
 * Seven members for the Weekend trip directory: the signed-in account, the two
 * saved contacts, and people outside the contact list. Only saved contacts open
 * a profile card. Two of the others match a search for "Lin".
 */
function groupMemberFixtures(ownUsername) {
  const self = ownUsername ?? "sim_main";
  return [
    { id: self, username: self, displayName: "Alex Morgan", roomDisplayName: "Alex" },
    { id: "sim_mei", username: "sim_mei", displayName: "Mei Chen", roomDisplayName: "Mei C.", nickname: "meimei" },
    { id: "sim_daniel", username: "sim_daniel", displayName: "Daniel Park", nickname: "dpark" },
    { id: "sim_lin", username: "sim_lin", displayName: "Lin Xiaoyu", roomDisplayName: "Lin", nickname: "xiaoyu" },
    { id: "sim_ailing", username: "sim_ailing", displayName: "Ailing Zhou", roomDisplayName: "Ailing", nickname: "zhou" },
    { id: "sim_priya", username: "sim_priya", displayName: "Priya Nair", roomDisplayName: "Priya" },
    { id: "sim_tomas", username: "sim_tomas", displayName: "Tomás Rivera", nickname: "tomas" },
  ];
}

/** The fields the daemon's member search matches, joined for a local filter. */
function memberSearchText(member) {
  return [member.displayName, member.roomDisplayName, member.nickname, member.alias, member.mentionName, member.username]
    .map((value) => value?.trim() ?? "")
    .filter(Boolean)
    .join(" ")
    .toLowerCase();
}

/** Serves the synthetic member directory, filtered by the same multi-word search the daemon applies. */
async function mockGroupMembers(page, ownUsername) {
  const members = groupMemberFixtures(ownUsername);
  await page.route("**/v1/accounts/*/groups/*/members*", (route) => {
    if (route.request().method() !== "GET")
      return route.continue();
    const search = new URL(route.request().url()).searchParams.get("search")?.trim().toLowerCase() ?? "";
    const terms = search.split(/\s+/).filter(Boolean);
    const items = terms.length
      ? members.filter((member) => terms.every((term) => memberSearchText(member).includes(term)))
      : members;
    return route.fulfill({ json: { items, nextCursor: null } });
  });
}

/** Opens the conversation details of a group and then its member directory. */
async function openGroupMembers(page) {
  await page.getByRole("button", { name: "Conversation details", exact: true }).click();
  await page.getByRole("button", { name: "View members", exact: true }).click();
  // The directory's title is translated from the same source string as a message
  // label, so its accessible name is not stable across catalogues; the panel
  // element itself is.
  const panel = page.locator('section.members-panel[role="dialog"]');
  await panel.waitFor();
  return panel;
}

/** A synthetic WeCom image bubble and the media lookup that cannot fetch its address. */
async function mockUnavailableMedia(page) {
  await page.route(/\/threads\/[^/]+\/messages(?:\?.*)?$/, async (route) => {
    const response = await route.fetch();
    if (!response.ok()) return route.fulfill({ response });
    const data = await response.json();
    const photo = data.items.find(message => message.type === 3);
    if (photo)
      data.items.push({ ...photo, id: "scene-wecom-media", serverId: "9010020" });
    await route.fulfill({ response, json: data });
  });
  await page.route("**/media/lookup", async (route) => {
    const { messageIds } = route.request().postDataJSON();
    const nativeIds = messageIds.filter(id => !id.startsWith("scene-"));
    const response = nativeIds.length ? await route.fetch({ postData: { messageIds: nativeIds } }) : null;
    if (response && !response.ok()) return route.fulfill({ response });
    const data = response ? await response.json() : { items: [] };
    for (const messageId of messageIds.filter(id => id.startsWith("scene-")))
      data.items.push({
        messageId,
        assets: [{ id: "wecom", kind: "image", variant: "normal", state: "unsupported", reason: "tp_media_dns_not_public", retryable: false }],
        error: null,
      });
    await route.fulfill({ json: data });
  });
}

/** A Channels video card whose download is halfway through, served from synthetic assets. */
async function mockChannelsVideo(page) {
  const coverUrl = "/v1/scene-channels-cover";
  const cover = { id: "cover", kind: "image", variant: "thumbnail", state: "available", contentUrl: coverUrl };
  await page.route(`**${coverUrl}`, route => route.fulfill({
    contentType: "image/svg+xml",
    body: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180"><rect width="320" height="180" fill="#9dd5df"/><path d="M0 156 100 43l72 93L232 65l88 91v24H0Z" fill="#39666a"/></svg>',
  }));
  await page.route(/\/threads\/[^/]+\/messages(?:\?.*)?$/, async (route) => {
    const response = await route.fetch();
    if (!response.ok()) return route.fulfill({ response });
    const data = await response.json();
    const photo = data.items.find(message => message.type === 3);
    if (photo)
      data.items.push({
        ...photo,
        id: "scene-channels-video",
        serverId: "9010001",
        type: 49,
        appMessageType: 51,
        link: { description: "A walk along the north trail after sunrise.", sourceName: "Trail journal", durationSeconds: 84 },
      });
    await route.fulfill({ response, json: data });
  });
  await page.route("**/media/lookup", async (route) => {
    const { messageIds } = route.request().postDataJSON();
    const nativeIds = messageIds.filter(id => !id.startsWith("scene-"));
    const response = nativeIds.length ? await route.fetch({ postData: { messageIds: nativeIds } }) : null;
    if (response && !response.ok()) return route.fulfill({ response });
    const data = response ? await response.json() : { items: [] };
    for (const messageId of messageIds.filter(id => id.startsWith("scene-")))
      data.items.push({
        messageId,
        assets: [cover, { id: "video", kind: "video", variant: "normal", state: "pending" }],
        error: null,
      });
    await route.fulfill({ json: data });
  });
  const job = { id: "scene-job", state: "running", phase: "downloading", retryable: true, completedBytes: 18 * 1024 ** 2, totalBytes: 30 * 1024 ** 2 };
  await page.route("**/messages/scene-channels-video/media-transfers", route => route.fulfill({ json: job }));
  await page.route("**/jobs/scene-job", route => route.fulfill({ json: job }));
}

/**
 * Appends one synthetic message to the conversation a scene opens. The loader
 * sorts by `createdAt`, so the appended row needs a later stamp than the world's
 * last message to land at the bottom of the timeline.
 */
async function mockAppendedMessage(page, overrides) {
  await page.route(/\/threads\/[^/]+\/messages(?:\?.*)?$/, async (route) => {
    const response = await route.fetch();
    if (!response.ok()) return route.fulfill({ response });
    const data = await response.json();
    const base = data.items[data.items.length - 1];
    data.items.push({
      ...base,
      serverId: null,
      link: undefined,
      location: undefined,
      friendRequest: undefined,
      quote: undefined,
      ...overrides,
    });
    await route.fulfill({ response, json: data });
  });
}

/**
 * Centers an element in the conversation's scroller. `scrollIntoView` lands
 * short in this list: its content box uses `justify-content: flex-end`, so the
 * browser's own centering leaves the element under the composer. The visible
 * offset follows from the scroller's own scrollTop instead.
 */
async function centerInMessageList(locator) {
  await locator.evaluate((element) => {
    const scroller = element.closest(".message-scroll");
    if (!scroller) return;
    const elementBox = element.getBoundingClientRect();
    const scrollerBox = scroller.getBoundingClientRect();
    const top = scroller.scrollTop + elementBox.top - scrollerBox.top
      - (scroller.clientHeight - elementBox.height) / 2;
    scroller.scrollTop = Math.max(0, top);
  });
}

/** Lets the browser lay out and paint a scroll change before the next measurement. */
function waitForFrames(page) {
  return page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
}

/** Top of the message composer, or null when the screen has none. */
async function composerTop(page) {
  const composer = page.locator(".composer");
  if (await composer.count() === 0) return null;
  const box = await composer.first().boundingBox();
  return box ? box.y : null;
}

/**
 * Waits for the conversation's photos to decode. A photo that arrives after the
 * first render makes the timeline taller, so centering before it lands would be
 * undone by the growth.
 */
async function settleMessageImages(page) {
  await page.waitForFunction(() => Boolean(document.querySelector(".message-scroll img.image-content")));
  await page.evaluate(() => Promise.all([...document.images].map(image => image.decode().catch(() => {}))));
  await waitForFrames(page);
}

/** A forwarded history card (V08): title plus one line from each forwarded sender. */
const HISTORY_TITLE = "周末山路计划";
const HISTORY_CARD_BODY = `[Chat History] ${HISTORY_TITLE}\n林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。\n许舟：我更新接驳车时间。`;
const HISTORY_CARD_PREVIEW = "林澈：集合点改到北坡入口。\n夏以南：第二队从山脊线走。\n许舟：我更新接驳车时间。";

/** The viewer record (V09): enough distinct lines to scroll on every viewport. */
const HISTORY_VIEWER_LINES = Array.from({ length: 62 }, (_, index) => {
  const line = String(index + 1).padStart(2, "0");
  return `林澈：第 ${line} 段山路记录，北坡入口集合后沿山脊线前进，手台保持开机。`;
});
const HISTORY_VIEWER_BODY = `[Chat History] ${HISTORY_TITLE}\n${HISTORY_VIEWER_LINES.join("\n")}`;
const HISTORY_VIEWER_ADDED_LINES = Array.from({ length: 24 }, (_, index) => {
  const line = String(HISTORY_VIEWER_LINES.length + index + 1).padStart(2, "0");
  return `夏以南：追加第 ${line} 段山路记录，第二队已到达山脊线。`;
});
/** Same id, longer body: the reader's offset must survive the update. */
const HISTORY_VIEWER_LONGER_BODY = `${HISTORY_VIEWER_BODY}\n${HISTORY_VIEWER_ADDED_LINES.join("\n")}`;
const HISTORY_VIEWER_NEW_LINE = HISTORY_VIEWER_ADDED_LINES[0];
/** The reader's own scroll offset, applied before the same-id update (V09). */
const HISTORY_VIEWER_SCROLL_TOP = 240;

/** A forwarded history quote (V13): more than 280 characters over more than three lines. */
const HISTORY_QUOTE_LINES = Array.from({ length: 8 }, (_, index) => {
  const line = String(index + 1).padStart(2, "0");
  return `林澈：第 ${line} 段转发记录，北坡入口集合后第二队从山脊线走，第一队沿旧路缓慢前进。`;
});
const HISTORY_QUOTE_BODY = `[Chat History] ${HISTORY_TITLE}\n${HISTORY_QUOTE_LINES.join("\n")}`;

/** The stamp that places every injected row after the world's own messages. */
const SCENE_MESSAGE_TIME = "2023-11-14T22:25:00Z";

/** Synthetic request conversations for visual review; never contact the live service. */
const requestSceneRows = [
  { id: "fr_scene_casey", peerId: "sim_casey", displayName: "Casey Morgan", direction: "incoming", message: "Hello, we met at the book club.", updatedAt: 1700000800, version: "scene-incoming-v1", isContact: false, actionable: true, attention: true, state: "request_received", history: [{ serverId: "123", message: "Hello, we met at the book club.", createdAt: 1700000800, direction: "incoming" }] },
  { id: "fr_scene_jordan", peerId: "sim_jordan", displayName: "Jordan Lee", direction: "outgoing", message: "Let's keep in touch.", updatedAt: 1700000700, version: "scene-outgoing-v1", isContact: false, actionable: false, attention: false, state: "request_sent", history: [{ serverId: "0", message: "Let's keep in touch.", createdAt: 1700000700, direction: "outgoing" }] },
];

/** Serves the synthetic inbox rows at the daemon's boundary. */
async function mockRequests(page) {
  await page.route("**/v1/accounts/*/contact-requests*", (route) => {
    if (route.request().method() !== "GET")
      return route.continue();
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith("/contact-requests"))
      return route.fulfill({ json: { items: requestSceneRows, nextCursor: null, pendingIncomingCount: 1, sourceGeneration: "scene", coverage: {}, asOfEventCursor: "0" } });
    const row = requestSceneRows.find(item => path.endsWith(`/contact-requests/${item.id}`));
    return row ? route.fulfill({ json: row }) : route.continue();
  });
}

export const scenes = [
  {
    name: "login-qr",
    route: "login",
    description: "Sign-in screen of an account that is not signed in, showing the QR code to scan.",
    viewports: ["desktop", "narrow"],
    setup: async (sim) => {
      await sim.addAccount(SPARE);
      return {};
    },
    target: () => ({ account: SPARE.id }),
    ready: async ({ page, expect }) => {
      await expect(page.getByRole("heading", { name: "Sign in with WeChat QR code" })).toBeVisible();
      await expect(page.getByRole("img", { name: "WeChat sign-in QR code" })).toBeVisible();
    },
    mask: qr,
  },
  {
    name: "chat-list",
    route: "chats",
    description: "The inbox with its filter tabs and unread badges, and the welcome pane beside it.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      for (const name of ["Mei Chen", "Daniel Park", "Weekend trip"]) await expect(row(page, name)).toBeVisible();
      await expect(page.locator(".filter-tabs").getByRole("button", { name: "All", exact: true })).toHaveClass(/active/);
      await expect(page.locator(".unread-badge").first()).toBeVisible();
    },
  },
  {
    name: "chat-filters",
    route: "chats",
    description: "The conversation filter tabs, the collapsed service categories and their unread badges.",
    viewports: ["desktop", "compact"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => {
      // The simulator has no official accounts or WeCom support chats. Add those
      // rows at the thread-list boundary while keeping its DM and group rows.
      await page.route(/\/threads(?:\?.*)?$/, async (route) => {
        const response = await route.fetch();
        if (!response.ok()) return route.fulfill({ response });
        const threads = await response.json();
        for (const [id, displayName, unreadCount, text] of [
          ["gh_scene_library", "City Library", 3, "New events this weekend"],
          ["sim_scene_metro@openim", "Metro Alerts", 12, "Your trip receipt is ready"],
        ]) {
          threads.items.push({
            id, peerId: id, accountId: ACCOUNT.id, displayName, unreadCount,
            kind: "direct", readStateVersion: "0", history: null,
            lastMessage: { id: `${id}-1`, type: 1, text, senderId: id, senderName: displayName, direction: "incoming", createdAt: null },
          });
        }
        await route.fulfill({ response, json: threads });
      });
    },
    ready: async ({ page, expect }) => {
      for (const name of ["Mei Chen", "Daniel Park", "Weekend trip"])
        await expect(row(page, name)).toBeVisible();
      // Service notifications collapse into one aggregate row each.
      const categories = page.locator(".thread-item.category-row");
      await expect(categories).toHaveCount(2);
      await expect(categories.filter({ hasText: "Service Notifications" })).toBeVisible();
      await expect(categories.filter({ hasText: "WeCom" })).toBeVisible();
      await expect(row(page, "City Library")).toHaveCount(0);
      await expect(row(page, "Metro Alerts")).toHaveCount(0);
    },
    actions: async ({ page, expect }) => {
      const tabs = page.locator(".filter-tabs");
      const tab = (name) => tabs.getByRole("button", { name, exact: true });
      const all = tab("All");
      const unread = tab("Unread");
      const direct = tab("Direct");
      const groups = tab("Groups");
      const wecom = tab("WeCom");
      const service = tab("Service Notifications");
      const categoryRows = page.locator(".thread-item.category-row");
      const serviceCategory = categoryRows.filter({ hasText: "Service Notifications" });
      const wecomCategory = categoryRows.filter({ hasText: "WeCom" });
      const mei = row(page, "Mei Chen");
      const daniel = row(page, "Daniel Park");
      const trip = row(page, "Weekend trip");
      const library = row(page, "City Library");
      const metro = row(page, "Metro Alerts");

      // Opening a category row reveals its indented conversations.
      await expect(all).toHaveClass(/active/);
      await serviceCategory.click();
      await expect(library).toBeVisible();
      await expect(library).toHaveClass(/nested/);
      await wecomCategory.click();
      await expect(metro).toBeVisible();
      await expect(metro).toHaveClass(/nested/);

      await direct.click();
      await expect(direct).toHaveClass(/active/);
      await expect(mei).toBeVisible();
      await expect(daniel).toBeVisible();
      await expect(trip).toHaveCount(0);
      await expect(library).toHaveCount(0);
      await unread.click();
      await expect(unread).toHaveClass(/active/);
      await expect(trip).toBeVisible();
      await expect(metro).toBeVisible();
      await groups.click();
      await expect(groups).toHaveClass(/active/);
      await expect(trip).toBeVisible();
      await expect(mei).toHaveCount(0);
      await wecom.click();
      await expect(wecom).toHaveClass(/active/);
      await expect(metro).toBeVisible();
      await expect(mei).toHaveCount(0);
      await service.click();
      await expect(service).toHaveClass(/active/);
      await expect(library).toBeVisible();
      await expect(metro).toHaveCount(0);
      await expect(mei).toHaveCount(0);

      // Back to every conversation: the categories keep their expanded state.
      await all.click();
      await expect(all).toHaveClass(/active/);
      await expect(trip).toBeVisible();
      await expect(library).toBeVisible();
      await expect(metro).toBeVisible();

      const search = page.getByPlaceholder("Search chats");
      await search.fill("Mei");
      await expect(mei).toBeVisible();
      await expect(library).toHaveCount(0);
      await expect(categoryRows).toHaveCount(0);
      await search.clear();
      await search.blur();
      await expect(library).toBeVisible();
    },
  },
  {
    name: "direct-chat",
    route: "chat",
    description: "A direct conversation with text from both sides and a photo.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => {
      const coverUrl = "/v1/scene-channels-cover";
      const cover = { id: "cover", kind: "image", variant: "thumbnail", state: "available", contentUrl: coverUrl };
      await page.route(`**${coverUrl}`, route => route.fulfill({
        contentType: "image/svg+xml",
        body: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180"><rect width="320" height="180" fill="#9dd5df"/><path d="M0 156 100 43l72 93L232 65l88 91v24H0Z" fill="#39666a"/></svg>',
      }));
      await page.route(/\/threads\/[^/]+\/messages(?:\?.*)?$/, async route => {
        const response = await route.fetch();
        if (!response.ok()) return route.fulfill({ response });
        const data = await response.json();
        const photo = data.items.find(message => message.type === 3);
        if (photo) {
          const link = { description: "A walk along the north trail after sunrise.", sourceName: "Trail journal" };
          data.items.push(
            { ...photo, id: "scene-channels-video", serverId: "9010001", type: 49, appMessageType: 51, link: { ...link, durationSeconds: 84 } },
            { ...photo, id: "scene-channels-article", serverId: "9010002", type: 49, appMessageType: 51, link: { ...link, description: "Notes and photos from the trail." } },
            { ...photo, id: "scene-media-failure", serverId: "9010003" },
          );
        }
        await route.fulfill({ response, json: data });
      });
      await page.route("**/media/lookup", async route => {
        const { messageIds } = route.request().postDataJSON();
        const nativeIds = messageIds.filter(id => !id.startsWith("scene-"));
        const response = nativeIds.length ? await route.fetch({ postData: { messageIds: nativeIds } }) : null;
        if (response && !response.ok()) return route.fulfill({ response });
        const data = response ? await response.json() : { items: [] };
        for (const messageId of messageIds.filter(id => id.startsWith("scene-"))) {
          const assets = messageId === "scene-channels-video"
            ? [cover, { id: "video", kind: "video", variant: "normal", state: "pending" }]
            : messageId === "scene-channels-article" ? [cover]
              : [{ id: "image", kind: "image", variant: "normal", state: "unsupported", reason: "tp_media_dns_not_public", retryable: false }];
          data.items.push({ messageId, assets, error: null });
        }
        await route.fulfill({ json: data });
      });
      await page.route("**/messages/scene-channels-video/media-transfers", route => route.fulfill({
        json: { id: "scene-job", state: "running", phase: "downloading", retryable: true, completedBytes: 18 * 1024 ** 2, totalBytes: 30 * 1024 ** 2 },
      }));
      await page.route("**/jobs/scene-job", route => route.fulfill({
        json: { id: "scene-job", state: "running", phase: "downloading", retryable: true, completedBytes: 18 * 1024 ** 2, totalBytes: 30 * 1024 ** 2 },
      }));
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      await expect(page.getByText("I booked the place near the station")).toBeAttached();
      await expect(page.locator("img.image-content")).toHaveCount(1);
      const avatarSize = await page.evaluate(() => window.innerWidth <= 768 ? "40px" : "52px");
      const avatarRadius = avatarSize === "40px" ? "8px" : "10px";
      await expect(page.locator(".message-row .message-avatar").first()).toHaveCSS("width", avatarSize);
      await expect(page.locator(".message-row .message-avatar").first()).toHaveCSS("border-radius", avatarRadius);
      await expect(page.locator(".message-row .bubble-text").first()).toHaveCSS("font-size", "18px");
      await expect(page.getByText("Media address unavailable", { exact: true })).toBeVisible();
      await expect(page.getByText("01:24", { exact: true })).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      const card = page.locator('[data-mid="scene-channels-video"]');
      const article = page.locator('[data-mid="scene-channels-article"]');
      const play = card.getByRole("button", { name: "Play", exact: true });
      const download = card.getByRole("button", { name: "Download", exact: true });
      const cover = card.getByRole("button", { name: "View cover", exact: true });
      let transfers = 0;
      page.on("request", request => {
        if (request.url().endsWith("/messages/scene-channels-video/media-transfers")) transfers++;
      });
      await expect(article.getByRole("button", { name: "Play", exact: true })).toHaveCount(0);
      await expect(article.getByRole("button", { name: "Download", exact: true })).toHaveCount(0);
      await cover.click();
      await expect(page.getByRole("dialog", { name: "Channels cover" }).locator("img")).toBeVisible();
      await page.keyboard.press("Escape");
      await expect(cover).toBeFocused();
      expect(transfers).toBe(0);
      await play.click();
      const viewer = page.getByRole("dialog", { name: "Channels video" });
      await expect(viewer.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "60");
      await page.keyboard.press("Escape");
      await expect(play).toBeFocused();
      await download.click();
      await expect(viewer.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "60");
      await page.keyboard.press("Escape");
      await expect(download).toBeFocused();
      expect(transfers).toBe(1);
    },
  },
  {
    name: "group-chat",
    route: "chat",
    description: "A group conversation where each message names its sender, ending in a photo.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.group }),
    ready: async ({ page, expect }) => {
      await expect(page.getByText("Who is driving on Saturday?")).toBeVisible();
      await expect(page.getByText("I can take my car, it fits four")).toBeVisible();
      await expect(page.locator("img.image-content")).toHaveCount(1);
    },
  },
  {
    name: "group-members",
    route: "chat",
    description: "The group member directory, with the signed-in account marked and saved contacts opening their profile.",
    viewports: ["desktop", "narrow", "compact"],
    setup: groupMemberWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.group }),
    prepare: async ({ page, world }) => { await mockGroupMembers(page, world.ownUsername); },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Weekend trip");
    },
    actions: async ({ page, expect }) => {
      const panel = await openGroupMembers(page);
      await expect(panel.locator(".members-meta")).toHaveText("7 members loaded");
      await expect(panel.locator(".member-row")).toHaveCount(7);
      for (const name of ["Alex Morgan", "Mei Chen", "Daniel Park", "Lin Xiaoyu", "Ailing Zhou", "Priya Nair", "Tomás Rivera"])
        await expect(panel.getByText(name, { exact: true })).toBeVisible();
      // The signed-in account carries the self badge and no row action.
      const self = panel.locator(".member-row").filter({ hasText: "Alex Morgan" });
      await expect(self.locator(".member-badge")).toHaveText("Me");
      await expect(self.locator(".member-main").locator("button")).toHaveCount(0);
      // Saved contacts open their profile card; other members only offer a mention.
      const mei = panel.locator(".member-row").filter({ has: page.getByText("Mei Chen", { exact: true }) });
      await expect(mei.getByRole("button", { name: "Contact details", exact: true })).toBeVisible();
      const priya = panel.locator(".member-row").filter({ has: page.getByText("Priya Nair", { exact: true }) });
      await expect(priya.getByRole("button", { name: "Contact details", exact: true })).toHaveCount(0);
      await expect(priya.getByRole("button", { name: "Mention Priya Nair", exact: true })).toBeVisible();
      await expect(panel.getByText("All available results shown")).toBeVisible();
    },
  },
  {
    name: "group-members-search",
    route: "chat",
    description: "A search in the group member directory, showing only the matching people outside the cached list.",
    viewports: ["desktop", "narrow", "compact"],
    setup: groupMemberWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.group }),
    prepare: async ({ page, world }) => { await mockGroupMembers(page, world.ownUsername); },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Weekend trip");
    },
    actions: async ({ page, expect }) => {
      const panel = await openGroupMembers(page);
      await expect(panel.locator(".member-row")).toHaveCount(7);
      const search = panel.getByRole("searchbox", { name: "Search group members" });
      const searchRequest = () => page.waitForResponse((response) => {
        const url = new URL(response.url());
        return url.pathname.endsWith("/members") && url.searchParams.get("search") === "Lin";
      });
      let request = searchRequest();
      await search.fill("Lin");
      await request;
      await expect(panel.locator(".members-meta")).toHaveText("Search results");
      await expect(panel.locator(".member-row")).toHaveCount(2);
      await expect(panel.getByText("Lin Xiaoyu", { exact: true })).toBeVisible();
      await expect(panel.getByText("Ailing Zhou", { exact: true })).toBeVisible();
      await expect(panel.getByText("7 members loaded")).toHaveCount(0);
      // Clearing the field restores the full list without another request.
      await panel.getByRole("button", { name: "Clear search", exact: true }).click();
      await expect(panel.locator(".members-meta")).toHaveText("7 members loaded");
      await expect(panel.locator(".member-row")).toHaveCount(7);
      // Search again so the captured state is the filtered one.
      request = searchRequest();
      await search.fill("Lin");
      await request;
      await expect(panel.locator(".member-row")).toHaveCount(2);
      await expect(panel.locator(".members-meta")).toHaveText("Search results");
    },
  },
  {
    name: "channels-video-player",
    route: "chat",
    description: "The Channels video viewer while its download is halfway, showing the progress bar and byte counts.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => { await mockChannelsVideo(page); },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      const card = page.locator('[data-mid="scene-channels-video"]');
      await expect(card.getByRole("button", { name: "Play", exact: true })).toBeVisible();
      await expect(card.getByText("01:24", { exact: true })).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      const card = page.locator('[data-mid="scene-channels-video"]');
      const play = card.getByRole("button", { name: "Play", exact: true });
      const viewer = page.getByRole("dialog", { name: "Channels video" });
      await play.click();
      await expect(viewer).toBeVisible();
      await expect(viewer.getByText("Fetching video", { exact: true })).toBeVisible();
      await expect(viewer.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "60");
      await expect(viewer.getByText("18 MB / 30 MB", { exact: true })).toBeVisible();
      // Closing removes the viewer and its scrim, and returns focus to the card.
      await page.keyboard.press("Escape");
      await expect(viewer).toHaveCount(0);
      await expect(page.locator(".media-viewer-scrim")).toHaveCount(0);
      await expect(play).toBeFocused();
      // Reopen so the captured state is the running download.
      await play.click();
      await expect(viewer).toBeVisible();
      await expect(viewer.getByRole("progressbar")).toHaveAttribute("aria-valuenow", "60");
    },
  },
  {
    name: "wecom-media-error",
    route: "chat",
    description: "A WeCom image whose media address cannot be fetched, showing the structured reason without the raw address.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => { await mockUnavailableMedia(page); },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      const bubble = page.locator('[data-mid="scene-wecom-media"]');
      await expect(bubble.getByText("Media address unavailable", { exact: true })).toBeVisible();
      await expect(bubble.getByText("View it in WeChat on your phone.", { exact: true })).toBeVisible();
      // Only the structured reason is rendered: no raw error code, XML or address.
      const text = await bubble.innerText();
      expect(text).not.toContain("tp_media_dns_not_public");
      expect(text).not.toContain("<");
      expect(text).not.toContain("http");
      await bubble.scrollIntoViewIfNeeded();
    },
    beforeCapture: async ({ page, expect }) => {
      // Settling re-sticks the list to the bottom, so center the failed card again
      // and check that the whole card is on screen above the composer.
      const card = page.locator('[data-mid="scene-wecom-media"] .media-failure');
      await expect(card).toBeVisible();
      await centerInMessageList(card);
      await waitForFrames(page);
      await expect.poll(async () => {
        const box = await card.boundingBox();
        const viewport = page.viewportSize();
        if (!box || !viewport) return "missing";
        const composer = await composerTop(page);
        const bottomLimit = composer === null ? viewport.height : composer - 4;
        if (box.y < 0 || box.y + box.height > viewport.height || box.y + box.height > bottomLimit)
          return `${Math.round(box.y)}..${Math.round(box.y + box.height)} limit=${Math.round(bottomLimit)} viewport=${viewport.height}`;
        return "inside";
      }).toBe("inside");
      const box = await card.boundingBox();
      const composer = await composerTop(page);
      console.log(`[wecom-media-error] viewport=${JSON.stringify(page.viewportSize())} `
        + `cardBox=${box ? [box.x, box.y, box.width, box.height].map(Math.round).join(",") : "missing"} `
        + `composerTop=${composer === null ? "none" : Math.round(composer)}`);
      // The capture runs in English and again in Chinese, so check the reason
      // and hint in the language currently shown.
      const chinese = await page.evaluate(() => document.documentElement.lang.startsWith("zh"));
      await expect(card.getByText(chinese ? "媒体地址不可用" : "Media address unavailable", { exact: true })).toBeVisible();
      await expect(card.getByText(chinese ? "请在手机微信查看。" : "View it in WeChat on your phone.", { exact: true })).toBeVisible();
    },
  },
  {
    name: "quoted-replies",
    route: "chat",
    description: "Quoted replies show the author name supplied with the quote above the quoted excerpt.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.group }),
    prepare: async ({ page }) => {
      // Synthetic API payloads exercise the browser's normal message-loading path.
      await page.route(/\/threads\/[^/]+\/messages(?:\?.*)?$/, async (route) => {
        const response = await route.fetch();
        if (!response.ok()) return route.fulfill({ response });
        const data = await response.json();
        const authors = ["Example Member", "Mei Chen", "Daniel Park"];
        data.items = data.items.slice(0, 3).map((message, index) => ({
          ...message, type: 49, appMessageType: 57, body: `Reply ${index + 1}`,
          quote: {
            type: 1,
            state: "embedded",
            serverId: `9900${index}`,
            embeddedText: `Quoted excerpt ${index + 1}`,
            senderName: authors[index],
          },
        }));
        await route.fulfill({ response, json: data });
      });
    },
    ready: async ({ page, expect }) => {
      const authors = page.locator(".quote-sender");
      await expect(authors).toHaveCount(3);
      for (const author of ["Example Member", "Mei Chen", "Daniel Park"])
        await expect(authors.filter({ hasText: new RegExp(`^${author}$`) })).toHaveCount(1);
    },
  },
  {
    name: "chat-history-card",
    route: "chat",
    description: "A forwarded chat history in the timeline, showing its title, a three-line preview and the button that opens the record.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => {
      await mockAppendedMessage(page, {
        id: "scene-history-card",
        type: 49,
        appMessageType: 19,
        senderId: "sim_mei",
        direction: "incoming",
        body: HISTORY_CARD_BODY,
        createdAt: SCENE_MESSAGE_TIME,
      });
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      const card = page.locator(".history-card");
      await expect(card).toHaveCount(1);
      await expect(card.locator(".history-card-title")).toHaveText(HISTORY_TITLE);
      // The preview is the server's first three readable lines, in order.
      expect(await card.locator(".history-card-preview").textContent()).toBe(HISTORY_CARD_PREVIEW);
      await expect(card.getByRole("button", { name: "View chat history", exact: true })).toBeVisible();
      // The raw marker body is replaced by the card, never shown beside it.
      expect(await page.locator("body").innerText()).not.toContain("[Chat History]");
      // Center the card so the composer does not cover its open button on a phone.
      await settleMessageImages(page);
      await centerInMessageList(card);
    },
  },
  {
    name: "chat-history-viewer",
    route: "chat",
    description: "The forwarded chat history viewer reading a long record at the reader's scroll position after the message body changed.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => {
      await mockAppendedMessage(page, {
        id: "scene-history-viewer",
        type: 49,
        appMessageType: 19,
        senderId: "sim_mei",
        direction: "incoming",
        body: HISTORY_VIEWER_BODY,
        createdAt: SCENE_MESSAGE_TIME,
      });
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      await expect(page.locator('[data-mid="scene-history-viewer"] .history-card')).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator('[data-mid="scene-history-viewer"] .history-card-open').click();
      const viewer = page.getByRole("dialog", { name: "Chat history" });
      await expect(viewer).toBeVisible();
      await expect(viewer.locator(".media-viewer-title span")).toHaveText(`Forwarded from · ${HISTORY_TITLE}`);
      // Every forwarded line, in the server's order.
      expect(await viewer.locator(".history-text").textContent()).toBe(HISTORY_VIEWER_LINES.join("\n"));

      const body = viewer.locator(".history-viewer-body");
      await body.evaluate((element, top) => {
        element.scrollTop = top;
        element.dispatchEvent(new Event("scroll"));
      }, HISTORY_VIEWER_SCROLL_TOP);
      await expect.poll(() => body.evaluate(element => element.scrollTop)).toBe(HISTORY_VIEWER_SCROLL_TOP);
      const before = await body.evaluate(element => element.scrollTop);

      // Update the already-open message in place through the dev server's store
      // module, the way a same-id server update rewrites the loaded body.
      await page.evaluate(async ({ id, nextBody }) => {
        const mod = await import("/src/store/state.ts");
        const state = mod.getState();
        mod.setMessages({
          items: state.messages.items.map(message => (message.id === id ? { ...message, body: nextBody } : message)),
        });
      }, { id: "scene-history-viewer", nextBody: HISTORY_VIEWER_LONGER_BODY });

      await expect.poll(async () => (await viewer.locator(".history-text").textContent())?.includes(HISTORY_VIEWER_NEW_LINE))
        .toBe(true);
      await expect.poll(() => body.evaluate(element => element.scrollTop)).toBe(HISTORY_VIEWER_SCROLL_TOP);
      const after = await body.evaluate(element => element.scrollTop);
      // Local evidence for the rework report; the assertion above is the gate.
      console.log(`[chat-history-viewer] scrollTop before=${before} after=${after}`);

      const text = await page.locator("body").innerText();
      expect(text).not.toContain("完整原文");
      expect(text.toLowerCase()).not.toContain("complete original");
    },
  },
  {
    name: "channels-quoted-card",
    route: "chat",
    description: "A reply quoting a Channels video, showing the sender, publisher and description text without any media controls.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page, world }) => {
      // Nothing on this path may fetch media for the quoted card.
      const mediaRequests = [];
      page.on("request", (request) => {
        const url = request.url();
        if (url.includes("scene-channels-quote"))
          mediaRequests.push(url);
        if (url.endsWith("/media/lookup") && (request.postData() ?? "").includes("scene-channels-quote"))
          mediaRequests.push(url);
      });
      world.quoteMediaRequests = mediaRequests;
      await mockAppendedMessage(page, {
        id: "scene-channels-quote",
        type: 49,
        appMessageType: 57,
        senderId: "sim_mei",
        direction: "incoming",
        body: "这段讨论可以参考。",
        createdAt: SCENE_MESSAGE_TIME,
        quote: {
          type: 49,
          state: "embedded",
          serverId: "scene-quoted",
          senderName: "林澈",
          embeddedText: "[Channels video] Trail journal: A walk along the north trail.",
          embeddedLink: {
            title: "A walk along the north trail",
            description: "Sunrise on the ridge",
            sourceName: "Trail journal",
            url: null,
          },
        },
      });
    },
    ready: async ({ page, expect, world }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      const block = page.locator(".quote-block.channels-quote");
      await expect(block).toHaveCount(1);
      await expect(block.locator(".quote-sender")).toHaveText("林澈 · Trail journal");
      await expect(block.locator(".quote-text")).toHaveText("Sunrise on the ridge");
      // The quote carries no cover, player or download action.
      await expect(block.getByRole("button")).toHaveCount(0);
      await expect(block.locator("img, video")).toHaveCount(0);
      expect(world.quoteMediaRequests).toEqual([]);
    },
    beforeCapture: async ({ page }) => {
      // Center the quote after settling, so the composer does not cover it on a phone.
      const block = page.locator(".quote-block.channels-quote");
      await settleMessageImages(page);
      await centerInMessageList(block);
      await waitForFrames(page);
    },
  },
  {
    name: "chat-history-quote",
    route: "chat",
    description: "A reply quoting a forwarded chat history, showing a shortened preview and the button that opens the full record.",
    viewports: ["desktop", "narrow", "compact"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei }),
    prepare: async ({ page }) => {
      await mockAppendedMessage(page, {
        id: "scene-history-quote",
        type: 49,
        appMessageType: 57,
        senderId: "sim_mei",
        direction: "incoming",
        body: "这段讨论可以参考。",
        createdAt: SCENE_MESSAGE_TIME,
        quote: {
          type: 19,
          state: "embedded",
          serverId: "scene-quote-history",
          senderName: "林澈",
          embeddedText: HISTORY_QUOTE_BODY,
        },
      });
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      const block = page.locator(".quote-block.history-quote");
      await expect(block).toHaveCount(1);
      await expect(block.locator(".quote-sender")).toHaveText("林澈");
      const preview = (await block.locator(".quote-text").textContent()) ?? "";
      // The source is longer than the clamp; the bubble keeps at most three
      // lines and marks the cut with one ellipsis.
      expect(Array.from(HISTORY_QUOTE_BODY).length).toBeGreaterThan(280);
      expect(HISTORY_QUOTE_LINES.length).toBeGreaterThan(3);
      expect(preview.endsWith("…")).toBe(true);
      expect(preview.split("\n").length).toBeLessThanOrEqual(3);
      expect(preview).toContain(HISTORY_QUOTE_LINES[0]);
      expect(preview).not.toContain(HISTORY_QUOTE_LINES[3]);
      await expect(block.getByRole("button", { name: "View chat history", exact: true })).toBeVisible();
    },
    beforeCapture: async ({ page }) => {
      // Center the quote after settling, so the composer does not cover it on a phone.
      const block = page.locator(".quote-block.history-quote");
      await settleMessageImages(page);
      await centerInMessageList(block);
      await waitForFrames(page);
    },
    actions: async ({ page, expect }) => {
      await page.getByRole("button", { name: "View chat history", exact: true }).click();
      const viewer = page.getByRole("dialog", { name: "Chat history" });
      await expect(viewer).toBeVisible();
      // The viewer shows the whole record, not the clamped bubble preview.
      expect(await viewer.locator(".history-text").textContent()).toBe(HISTORY_QUOTE_LINES.join("\n"));
      await page.keyboard.press("Escape");
      await expect(viewer).toHaveCount(0);
      await expect(page.locator(".quote-block.history-quote")).toBeVisible();
    },
  },
  {
    name: "message-deep-link",
    route: "message",
    description: "A conversation opened at one message, which is scrolled into view.",
    viewports: ["desktop"],
    setup: async (sim) => {
      const world = await standardWorld(sim);
      // Enough later messages that the target starts above the fold, so the
      // screenshot proves the deep link scrolled to it rather than to the end.
      for (let index = 1; index <= 14; index += 1) {
        await sim.advance(10);
        await sim.inbound(world.mei, `Later message ${index}`);
      }
      await sim.settled(world.mei, 14);
      return world;
    },
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei, message: world.booked }),
    ready: async ({ page, expect, world }) => {
      const target = page.locator(`[data-mid="${world.booked}"]`);
      await expect(target).toHaveCount(1);
      await expect(target).toBeInViewport();
      await expect(page.locator("[data-mid]").last()).not.toBeInViewport();
    },
  },
  {
    name: "image-lightbox",
    route: "media",
    description: "The photo viewer opened over a conversation, on the photo Mei sent.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.mei, message: world.photo }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".chat-header h2")).toHaveText("Mei Chen");
      await expect(page.locator("img.image-content")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator("img.image-content").click();
      await expect(page.locator(".lightbox img")).toBeVisible();
    },
  },
  {
    name: "chat-info",
    route: "info",
    description: "Details of a group conversation with its cached members and conversation flags.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: (world) => ({ account: ACCOUNT.id, thread: world.group }),
    ready: async ({ page, expect }) => {
      const details = page.locator(".chat-details");
      await expect(details).toBeVisible();
      await expect(details.locator(".details-head strong")).toHaveText("Conversation details");
      await expect(details.locator(".details-profile strong")).toHaveText("Weekend trip");
      await expect(details.getByText("Conversation type")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.getByRole("button", { name: "View members" }).click();
      const members = page.getByRole("dialog", { name: "Group members" });
      await expect(members).toBeVisible();
      await expect(members.getByRole("searchbox", { name: "Search group members" })).toBeFocused();
      await expect(members.getByText("Weekend trip", { exact: true })).toBeVisible();
    },
    // The conversation ID of a group is random.
    mask: (page) => [page.locator(".chat-details code")],
  },
  {
    name: "contacts",
    route: "contacts",
    description: "The contact list of an account, grouped by contact kind.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.getByRole("heading", { name: "Contacts", exact: true })).toBeVisible();
      await expect(contactRow(page, "Mei Chen")).toBeVisible();
      await expect(contactRow(page, "Daniel Park")).toBeVisible();
    },
  },
  {
    name: "friend-requests",
    route: "requests",
    description: "The friend-request inbox with received and sent requests and its direction tabs.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => { await mockRequests(page); },
    ready: async ({ page, expect }) => {
      const panel = page.locator(".requests-panel");
      await expect(panel.locator("h2")).toHaveText("Friend requests");
      await expect(panel.getByText("Casey Morgan", { exact: true })).toBeVisible();
      await expect(panel.getByText("Jordan Lee", { exact: true })).toBeVisible();
      await expect(panel.locator(".request-tabs .request-tab.active")).toHaveText("All");
    },
  },
  {
    name: "friend-request-review",
    route: "requests",
    description: "One request opened from the inbox, with its greeting, history and accept action.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => { await mockRequests(page); },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".requests-panel .requests-row").filter({ hasText: "Casey Morgan" })).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator(".requests-row").filter({ hasText: "Casey Morgan" }).click();
      const dialog = page.locator(".requests-detail");
      await expect(dialog).toBeVisible();
      await expect(dialog.getByText("Request history")).toBeVisible();
      await expect(dialog.getByText("Relationship privacy")).toBeVisible();
      await expect(dialog.getByRole("button", { name: "Accept", exact: true })).toBeVisible();
    },
  },
  {
    name: "friend-request-needs-review",
    route: "requests",
    description: "A friend-request accept whose remote outcome is unknown; the UI stops polling and asks the user to refresh.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => {
      await mockRequests(page);
      const operation = {
        accountId: ACCOUNT.id,
        createdAt: "2026-11-20T00:00:00Z",
        id: "op-needs-review",
        kind: "contact_mutation",
        result: { action: "accept_request", remoteOutcome: "unknown" },
        state: "needs_review",
        updatedAt: "2026-11-20T00:00:00Z",
      };
      await page.route("**/v1/accounts/*/contact-requests/*/accept", (route) =>
        route.fulfill({ json: operation }));
      await page.route("**/v1/accounts/*/operations/op-needs-review", (route) =>
        route.fulfill({ json: operation }));
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".requests-panel .requests-row").filter({ hasText: "Casey Morgan" })).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator(".requests-row").filter({ hasText: "Casey Morgan" }).click();
      const dialog = page.locator(".requests-detail");
      await dialog.getByRole("button", { name: "Accept", exact: true }).click();
      await expect(dialog.locator(".detail-status.blocked")).toHaveText(
        "The operation outcome is unknown. Refresh later to check whether it completed.",
      );
      await expect(dialog.getByRole("button", { name: "Accept", exact: true })).toBeEnabled();
      await expect(dialog.getByRole("button", { name: "Processing…", exact: true })).toHaveCount(0);
    },
  },
  {
    name: "contact-details",
    route: "contacts",
    description: "A saved contact card with remark editing and relationship privacy, opened from the contact list.",
    viewports: ["desktop", "compact"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(contactRow(page, "Mei Chen")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      const target = contactRow(page, "Mei Chen");
      await target.hover();
      await target.locator(".contact-details").click();
      const card = page.locator(".contact-card");
      await expect(card).toBeVisible();
      await expect(card.locator(".contact-field input")).toBeVisible();
      await expect(card.getByText("Relationship privacy")).toBeVisible();
    },
  },
  {
    name: "contact-details-remove",
    route: "contacts",
    description: "The contact card's remove confirmation, which keeps chat history.",
    viewports: ["desktop", "compact"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(contactRow(page, "Mei Chen")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      const target = contactRow(page, "Mei Chen");
      await target.hover();
      await target.locator(".contact-details").click();
      const card = page.locator(".contact-card");
      await expect(card).toBeVisible();
      await card.getByRole("button", { name: "Remove contact", exact: true }).click();
      await expect(card.getByText("Remove this person from your contacts. Your chat history stays.")).toBeVisible();
    },
  },
  {
    name: "add-contact",
    route: "new-chat",
    description: "Server discovery and the greeting and privacy choices shown before a friend request is sent.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => {
      await page.route("**/v1/accounts/*/search/contacts", route => route.fulfill({
        json: { displayName: "avery.example", recipientRef: "scene-only-reference", expiresAt: 1700001400, source: "wechat", request: null, contactId: null },
      }));
    },
    ready: async ({ page, expect }) => {
      await expect(page.locator(".contact-dialog .contact-head strong")).toHaveText("New chat");
    },
    actions: async ({ page, expect }) => {
      const dialog = page.locator(".contact-dialog");
      await dialog.getByPlaceholder("Search contacts or enter a WeChat ID").fill("avery.example");
      await dialog.locator(".discovery-trigger").click();
      await expect(dialog.getByText("avery.example", { exact: true })).toBeVisible();
      await dialog.getByRole("button", { name: "Add friend", exact: true }).click();
      await expect(dialog.getByPlaceholder("Write a greeting; they will see it")).toBeVisible();
    },
  },
  {
    name: "omni-search",
    route: "chats",
    description: "The ⌘K search dialog with contacts, groups and matching messages in separate sections.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    prepare: async ({ page }) => {
      // Only the account-wide message search; conversation history keeps its own route.
      await page.route(/\/v1\/accounts\/[^/]+\/messages\?/, async route => route.fulfill({
        json: { items: [{ id: "scene_message", accountId: ACCOUNT.id, threadId: "sim_mei", serverId: "9007199254740999", senderId: "sim_mei", type: 1, direction: "incoming", body: "Are we still on for lunch tomorrow?", createdAt: "2023-11-14T22:15:00Z", version: "scene" }], nextCursor: null },
      }));
    },
    ready: async ({ page, expect }) => {
      await expect(row(page, "Mei Chen")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.keyboard.press("Control+k");
      const dialog = page.locator(".global-search-dialog");
      await expect(dialog).toBeVisible();
      await dialog.getByPlaceholder("Search contacts, groups or messages").fill("lunch");
      await expect(dialog.getByText("Are we still on for lunch tomorrow?")).toBeVisible();
    },
  },
  {
    name: "new-chat",
    route: "new-chat",
    description: "The dialog for starting a direct conversation, searching the contact list.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      const dialog = page.locator(".contact-dialog");
      await expect(dialog).toBeVisible();
      await expect(dialog.locator(".contact-head strong")).toHaveText("New chat");
    },
    actions: async ({ page, expect }) => {
      const dialog = page.locator(".contact-dialog");
      await dialog.getByPlaceholder("Search contacts or enter a WeChat ID").fill("Daniel");
      const item = dialog.locator(".contact-item").filter({ hasText: "Daniel Park" });
      await expect(item).toBeVisible();
    },
  },
  {
    name: "settings",
    route: "settings",
    description: "The settings popover that opens from its button in the rail.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      const popover = page.locator(".settings-popover");
      await expect(popover).toBeVisible();
      await expect(popover.locator(".settings-head strong")).toHaveText("Interface settings");
      await expect(popover.getByText("Media and cache")).toBeVisible();
    },
  },
  {
    name: "settings-category",
    route: "settings",
    description: "A settings category opened from the directory on a phone, covering the tab bar.",
    viewports: ["narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      const popover = page.locator(".settings-popover");
      await expect(popover).toBeVisible();
      await popover.getByRole("button", { name: /Account and connection/ }).click();
      const overlay = page.locator(".settings-overlay");
      await expect(overlay).toBeVisible();
      // The overlay is fixed to the viewport, not to the 50px tab bar.
      const box = await overlay.boundingBox();
      expect(box?.height ?? 0).toBeGreaterThan(600);
      await expect(page.locator(".settings-modal")).toBeVisible();
    },
  },
  {
    name: "ai-chat",
    route: "chats",
    description: "The AI chat panel, opened from the rail, with no service configured yet.",
    viewports: ["desktop", "narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".thread-sidebar")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator('.rail-button[data-view="ai"]').click();
      const panel = page.locator(".ai-page");
      await expect(panel).toBeVisible();
      // Phones start on the session list; desktops already show the conversation.
      await panel.locator(".ai-new-session").click();
      await expect(panel.getByText("Start a new conversation with the AI assistant.")).toBeVisible();
      // The session list keeps the bottom bar; an open conversation takes the whole screen.
      if ((page.viewportSize()?.width ?? 0) <= 768)
        await expect(page.locator(".app-rail")).toBeHidden();
    },
  },
  {
    name: "ai-sessions",
    route: "chats",
    description: "The AI session list on a phone, with the new-conversation button and the archived section.",
    viewports: ["narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".thread-sidebar")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator('.rail-button[data-view="ai"]').click();
      const panel = page.locator(".ai-page");
      await expect(panel).toHaveClass(/is-mobile-list/);
      await expect(panel.getByRole("button", { name: "New conversation", exact: true })).toBeVisible();
      // The session list behaves like the chats and contacts lists: the tab bar stays.
      await expect(page.locator(".app-rail")).toBeVisible();
    },
  },
  {
    name: "ai-settings",
    route: "chats",
    description: "The AI settings form for the current WeChat account, opened from the conversation header.",
    viewports: ["narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".thread-sidebar")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator('.rail-button[data-view="ai"]').click();
      const panel = page.locator(".ai-page");
      await expect(panel).toBeVisible();
      await panel.locator(".ai-head .ai-icon-button").click();
      await expect(page.locator(".settings-overlay")).toBeVisible();
      await expect(page.locator(".settings-modal")).toBeVisible();
      await expect(page.locator(".settings-modal .ai-settings-form")).toBeVisible();
      await expect(page.locator(".ai-settings")).toHaveCount(0);
    },
  },
  {
    name: "ai-settings-detail",
    route: "chats",
    description: "The AI settings form opened from an open conversation, a phone screen that hides the navigation rail.",
    viewports: ["narrow"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".thread-sidebar")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator('.rail-button[data-view="ai"]').click();
      const panel = page.locator(".ai-page");
      await expect(panel).toBeVisible();
      // An open conversation takes the whole screen and the rail is hidden, so
      // the settings layers must not be inside it: a child of a hidden element
      // measures 0x0 and the reader sees nothing after pressing the gear.
      await panel.locator(".ai-new-session").click();
      await expect(panel).toHaveClass(/is-mobile-chat/);
      await expect(page.locator(".app-rail")).toBeHidden();
      await panel.locator(".ai-head .ai-icon-button").click();
      const size = async (locator) => {
        const box = await locator.boundingBox();
        expect(box).not.toBeNull();
        const viewport = page.viewportSize();
        expect(box.width).toBeGreaterThan(0);
        expect(box.height).toBeGreaterThan(0);
        expect(box.x).toBeGreaterThanOrEqual(0);
        expect(box.y).toBeGreaterThanOrEqual(0);
        expect(box.x + box.width).toBeLessThanOrEqual((viewport?.width ?? 0) + 1);
        expect(box.y + box.height).toBeLessThanOrEqual((viewport?.height ?? 0) + 1);
      };
      const overlay = page.locator(".settings-overlay");
      await expect(overlay).toBeVisible();
      await size(overlay);
      const form = page.locator(".settings-modal .ai-settings-form");
      await expect(form).toBeVisible();
      await size(form);
      // Escape closes the modal and leaves the directory open, focused on the
      // row that opened it, so the setting can be found again.
      await page.keyboard.press("Escape");
      await expect(overlay).toBeHidden();
      const popover = page.locator(".settings-popover");
      await expect(popover).toBeVisible();
      await size(popover);
      await expect
        .poll(() => page.evaluate(() => document.activeElement?.textContent ?? ""))
        .toContain("AI settings");
      // Reopen it for the screenshot.
      await popover.locator(".directory-row", { hasText: "AI settings" }).click();
      await expect(form).toBeVisible();
      await size(form);
    },
  },
  {
    name: "account-menu",
    route: "chats",
    description: "The account popover at the top of the rail, with its connection rows and sign-out.",
    viewports: ["desktop"],
    setup: standardWorld,
    target: () => ({ account: ACCOUNT.id }),
    ready: async ({ page, expect }) => {
      await expect(page.locator(".thread-sidebar")).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.locator(".rail-avatar-button").click();
      const popover = page.locator(".account-popover");
      await expect(popover).toBeVisible();
      await expect(popover.getByText("Alex Morgan", { exact: true })).toBeVisible();
      await expect(popover.getByText("Sign out")).toBeVisible();
    },
  },
  {
    name: "desktop-hub-connect",
    route: "servers",
    description: "The desktop app's hub picker, shown when no hub has been connected yet.",
    viewports: ["desktop", "narrow"],
    setup: async () => ({}),
    prepare: ({ page }) => desktopBridge(page, { settings: LEFTOVER_HUB_SETTINGS }),
    target: () => ({}),
    ready: async ({ page, expect }) => {
      await expect(page.getByRole("heading", { name: "Welcome to AgentWechat" })).toBeVisible();
      await expect(page.getByRole("button", { name: "Use this device" })).toBeVisible();
    },
  },
  {
    name: "desktop-leftover-hub",
    route: "servers",
    description: "The desktop app's first screen when a hub left running by an earlier session holds the local port.",
    viewports: ["desktop", "narrow"],
    setup: async () => ({}),
    prepare: ({ page }) =>
      desktopBridge(page, {
        bootstrapError: LEFTOVER_HUB_SETTINGS.localHubError,
        settings: LEFTOVER_HUB_SETTINGS,
      }),
    target: () => ({}),
    ready: async ({ page, expect }) => {
      await expect(page.getByRole("heading", { name: "Welcome to AgentWechat" })).toBeVisible();
      await expect(page.getByRole("button", { name: "Stop leftover hub" })).toBeVisible();
    },
  },
  {
    name: "desktop-settings",
    route: "servers",
    description: "Desktop settings, including whether this device's hub keeps running while another hub is used.",
    viewports: ["desktop", "narrow"],
    setup: async () => ({}),
    prepare: ({ page }) =>
      desktopBridge(page, {
        bootstrapError: LEFTOVER_HUB_SETTINGS.localHubError,
        settings: LEFTOVER_HUB_SETTINGS,
      }),
    target: () => ({}),
    ready: async ({ page, expect }) => {
      await expect(page.getByRole("heading", { name: "Welcome to AgentWechat" })).toBeVisible();
    },
    actions: async ({ page, expect }) => {
      await page.getByRole("button", { name: "Desktop settings" }).click();
      await expect(page.getByRole("heading", { name: "Desktop settings" })).toBeVisible();
      await expect(page.getByRole("checkbox", { name: "Keep this device’s hub running" })).toBeVisible();
      await expect(page.getByRole("button", { name: "Stop leftover hub" })).toBeVisible();
    },
  },
];
