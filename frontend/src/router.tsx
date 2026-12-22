import {
  createRouter,
  createRoute,
  createRootRouteWithContext,
  createMemoryHistory,
  lazyRouteComponent,
} from "@tanstack/react-router";
import { AppShell } from "./components/Layout/AppShell";
import type { RouterContext } from "./types/router";
import { validatePanelSearch } from "./types/panel";
import { RootPage } from "./pages/Root";
import { GroupsPage } from "./pages/Groups";
import { GroupPage } from "./pages/Group";
import { ChannelPage } from "./pages/Channel";
import { DMsPage } from "./pages/DMs";
import { DMPage } from "./pages/DM";
import { DMSettingsPage } from "./pages/DMSettings";
import { LeaveGroupPage } from "./pages/LeaveGroup";
import { CreateGroupPage } from "./pages/CreateGroupPage";
import { SearchGroupPage } from "./pages/SearchGroupPage";
import { ImportPage, validateImportSearch } from "./pages/ImportPage";
import { CreateChannelPage } from "./pages/CreateChannelPage";
import { StartDMPage } from "./pages/StartDMPage";
import { SettingsPage } from "./pages/SettingsPage";
import { SettingsHubPage } from "./pages/SettingsHub";
import { UserProfilePage } from "./pages/UserProfile";
import { InvitesPage } from "./pages/InvitesPage";
import { JoinByInvitePage } from "./pages/JoinByInvitePage";
import { InviteLinkLandingPage } from "./pages/InviteLinkLandingPage";
import { JoinRequestsPage } from "./pages/JoinRequestsPage";
import { AllJoinRequestsPage } from "./pages/AllJoinRequestsPage";
import { InviteMemberPage } from "./pages/InviteMemberPage";
import { MembersPage } from "./pages/MembersPage";
import { KickMemberPage } from "./pages/KickMemberPage";
import { ResetAliasPage } from "./pages/ResetAliasPage";
import { GroupAliasPage } from "./pages/GroupAliasPage";
import { SearchPage } from "./pages/Search";
import { RequestsPage } from "./pages/RequestsPage";
import { BlockedPage } from "./pages/BlockedPage";
import { RenameChannelPage } from "./pages/RenameChannelPage";
import { RenameGroupPage } from "./pages/RenameGroupPage";
import { GroupEmojiPage } from "./pages/GroupEmojiPage";
import { BotsPage } from "./pages/BotsPage";
import { AddBotPage } from "./pages/AddBotPage";
import { BotPage } from "./pages/BotPage";
import { AddBotHostPage } from "./pages/AddBotHostPage";
import { DeleteBotPage } from "./pages/DeleteBotPage";
import { RolesPage } from "./pages/RolesPage";
import { NewRolePage } from "./pages/NewRolePage";
import { RolePage } from "./pages/RolePage";
import { AddRoleMembersPage } from "./pages/AddRoleMembersPage";
import { BringInHistoryPage } from "./pages/BringInHistoryPage";
import { ConnectedAccountsPage } from "./pages/ConnectedAccountsPage";
import { DiscordClaimsPage, validateDiscordClaimsSearch } from "./pages/DiscordClaimsPage";
import { SavedPage } from "./pages/SavedPage";
import { SecretChannelMembersPage } from "./pages/SecretChannelMembersPage";
import { AddSecretChannelMembersPage } from "./pages/AddSecretChannelMembersPage";
import { HiddenSecretChannelsPage } from "./pages/HiddenSecretChannelsPage";

export type { RouterContext };

// Search params live on the ROOT route: the right panel (#824) is AppShell chrome.
const rootRoute = createRootRouteWithContext<RouterContext>()({
  component: AppShell,
  validateSearch: validatePanelSearch,
});

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: RootPage,
});

const groupsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups",
  component: GroupsPage,
});

// /groups/new and /groups/search before /groups/$groupId.
const createGroupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/new",
  component: CreateGroupPage,
});

const searchGroupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/search",
  component: SearchGroupPage,
});

// Importing from another app's export (#1179): pick the source, then structure, then message history.
const importRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/import",
  component: ImportPage,
  validateSearch: validateImportSearch,
});

const groupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId",
  component: GroupPage,
});

const channelRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/channels/$channelId",
  component: ChannelPage,
});

const createChannelRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/channels/new",
  component: CreateChannelPage,
});

const renameChannelRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/channels/$channelId/rename",
  component: RenameChannelPage,
});

// A secret channel's people (#2555): parameterized, so not a registered static page.
const secretChannelMembersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/channels/$channelId/members",
  component: SecretChannelMembersPage,
});

const addSecretChannelMembersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/channels/$channelId/members/add",
  component: AddSecretChannelMembersPage,
});

// The secret channels an admin is not in (#2555): how many, and delete.
const hiddenSecretChannelsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/secret-channels",
  component: HiddenSecretChannelsPage,
});

const renameGroupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/rename",
  component: RenameGroupPage,
});

// Custom emoji (#848); parameterized, so not a registered static page.
const groupEmojiRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/emoji",
  component: GroupEmojiPage,
});

const membersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/members",
  component: MembersPage,
});

const kickMemberRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/members/$userId/kick",
  component: KickMemberPage,
});

// #2003: an admin resets a member's alias; a member's profile as this group shows them.
const resetAliasRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/members/$userId/reset-alias",
  component: ResetAliasPage,
});

const memberProfileRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/members/$userId",
  component: UserProfilePage,
});

// Bots (#1182): group settings pages, parameterized, so not registered static pages.
const botsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/bots",
  component: BotsPage,
});

const addBotRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/bots/new",
  component: AddBotPage,
});

const botRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/bots/$botId",
  component: BotPage,
});

const addBotHostRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/bots/$botId/add-host",
  component: AddBotHostPage,
});

const deleteBotRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/bots/$botId/delete",
  component: DeleteBotPage,
});

// Group roles (#294): group menu → Roles, every member reads them; admins manage them (#2580).
const tagsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/roles",
  component: RolesPage,
});

const newTagRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/roles/new",
  component: NewRolePage,
});

const tagRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/roles/$roleId",
  component: RolePage,
});

const addRoleMembersRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/roles/$roleId/add",
  component: AddRoleMembersPage,
});

// Moving a group (#1180): group settings → Bring in history, admins only. Discord runs here;
// Slack, Telegram and Matrix open the import page.
const bringInHistoryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/history",
  component: BringInHistoryPage,
});

// Claiming forwarded Discord messages (#2465): any member, from a forwarded message or group settings.
const discordClaimsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/discord-claims",
  component: DiscordClaimsPage,
  validateSearch: validateDiscordClaimsSearch,
});

const joinRequestsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/join-requests",
  component: JoinRequestsPage,
});

const inviteMemberRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/invite",
  component: InviteMemberPage,
});

const leaveGroupRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/leave",
  component: LeaveGroupPage,
});

const voiceChannelRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/groups/$groupId/voice/$channelId",
  component: lazyRouteComponent(() => import("./pages/VoiceChannel"), "VoiceChannelPage"),
});

const dmsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms",
  component: DMsPage,
});

// /dms/new, /dms/requests, /dms/blocked before /dms/$conversationId.
const startDMRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms/new",
  component: StartDMPage,
});

const dmRequestsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms/requests",
  component: RequestsPage,
});

const dmBlockedRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms/blocked",
  component: BlockedPage,
});

const dmRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms/$conversationId",
  component: DMPage,
});

const dmSettingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/dms/$conversationId/settings",
  component: DMSettingsPage,
});

const preferencesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/preferences",
  component: lazyRouteComponent(() => import("./pages/PreferencesPage"), "PreferencesPage"),
});

// #1944: the language list, reached from Preferences' Language row.
const languageRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/preferences/language",
  component: lazyRouteComponent(() => import("./pages/LanguagePage"), "LanguagePage"),
});

const voiceSettingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/voice-settings",
  component: lazyRouteComponent(() => import("./pages/VoiceSettingsPage"), "VoiceSettingsPage"),
});

const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/settings",
  component: SettingsHubPage,
});

const userRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/user",
  component: SettingsPage,
});

// Connected accounts (#1180): claim the messages a moved group brought in, per source.
const connectedAccountsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/connected-accounts",
  component: ConnectedAccountsPage,
});

const userProfileRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/user/$userId",
  component: UserProfilePage,
});

// #2003: the signed-in user's alias in one group (parameterized, so no nav entry).
const groupAliasRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/user/aliases/$groupId",
  component: GroupAliasPage,
});

const securityRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security",
  component: lazyRouteComponent(() => import("./pages/SecurityPage"), "SecurityPage"),
});

// The full security-event log (#1548); Security shows only the newest three.
const securityEventsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security/events",
  component: lazyRouteComponent(() => import("./pages/SecurityEventsPage"), "SecurityEventsPage"),
});

const changePinRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security/change-pin",
  component: lazyRouteComponent(() => import("./pages/ChangePinPage"), "ChangePinPage"),
});

// Report a user (#1213) or message; parameterized.
const reportUserRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/report/$userId",
  component: lazyRouteComponent(() => import("./pages/ReportPage"), "ReportPage"),
});

const reportMessageRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/report/$userId/$conversationId/$messageId",
  component: lazyRouteComponent(() => import("./pages/ReportPage"), "ReportPage"),
});

const linkDeviceRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security/link-device",
  component: lazyRouteComponent(() => import("./pages/LinkDevicePage"), "LinkDevicePage"),
});

// #1735: copy message history here from another of the user's devices.
const copyHistoryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security/copy-history",
  component: lazyRouteComponent(() => import("./pages/CopyHistoryPage"), "CopyHistoryPage"),
});
// #1735: the source device's approval page for one request; parameterized, so not a nav/search page.
const historyTransferApprovalRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/security/history-transfer/$transferId",
  component: lazyRouteComponent(() => import("./pages/HistoryTransferApprovalPage"), "HistoryTransferApprovalPage"),
});
const invitesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/invites",
  component: InvitesPage,
});

const joinByInviteRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/join",
  component: JoinByInvitePage,
});

// Parameterized, so exempt from the three-place static-page registration.
const inviteLinkLandingRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/invite/$token",
  component: InviteLinkLandingPage,
});

const allJoinRequestsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/join-requests",
  component: AllJoinRequestsPage,
});

const searchRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/search",
  component: SearchPage,
});

const diagnosticsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/diagnostics",
  component: lazyRouteComponent(() => import("./pages/DiagnosticsPage"), "DiagnosticsPage"),
});

const openSourceRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/open-source",
  component: lazyRouteComponent(() => import("./pages/OpenSourcePage"), "OpenSourcePage"),
});

const openSourceLicenseRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/open-source/$packageId",
  component: lazyRouteComponent(() => import("./pages/OpenSourceLicensePage"), "OpenSourceLicensePage"),
});

const keyboardShortcutsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/shortcuts",
  component: lazyRouteComponent(() => import("./pages/KeyboardShortcutsPage"), "KeyboardShortcutsPage"),
});

const updateRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/update",
  component: lazyRouteComponent(() => import("./pages/UpdatePage"), "UpdatePage"),
});

const callRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/call/$callId",
  component: lazyRouteComponent(() => import("./pages/Call"), "CallPage"),
});

// #1639: full-page incoming-call takeover; parameterized, so not a nav/search page.
const incomingCallRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/incoming-call/$callId",
  component: lazyRouteComponent(() => import("./pages/IncomingCallPage"), "IncomingCallPage"),
});

const savedRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/saved",
  component: SavedPage,
});

const vaultRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/vault",
  component: lazyRouteComponent(() => import("./pages/Vault"), "VaultPage"),
});

const arcadeRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/arcade",
  component: lazyRouteComponent(() => import("./pages/ArcadePage"), "ArcadePage"),
});

// The terminal pane is AppShell's (PTY survives navigation); this only sets the URL.
const terminalRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/terminal",
  component: () => null,
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  groupsRoute,
  createGroupRoute,
  searchGroupRoute,
  importRoute,
  groupRoute,
  channelRoute,
  createChannelRoute,
  renameChannelRoute,
  secretChannelMembersRoute,
  addSecretChannelMembersRoute,
  hiddenSecretChannelsRoute,
  renameGroupRoute,
  groupEmojiRoute,
  membersRoute,
  kickMemberRoute,
  resetAliasRoute,
  memberProfileRoute,
  joinRequestsRoute,
  botsRoute,
  addBotRoute,
  botRoute,
  addBotHostRoute,
  deleteBotRoute,
  tagsRoute,
  newTagRoute,
  tagRoute,
  addRoleMembersRoute,
  bringInHistoryRoute,
  discordClaimsRoute,
  inviteMemberRoute,
  leaveGroupRoute,
  voiceChannelRoute,
  dmsRoute,
  startDMRoute,
  dmRequestsRoute,
  dmBlockedRoute,
  dmRoute,
  dmSettingsRoute,
  preferencesRoute,
  languageRoute,
  voiceSettingsRoute,
  settingsRoute,
  userRoute,
  connectedAccountsRoute,
  userProfileRoute,
  groupAliasRoute,
  securityRoute,
  securityEventsRoute,
  changePinRoute,
  linkDeviceRoute,
  copyHistoryRoute,
  historyTransferApprovalRoute,
  reportUserRoute,
  reportMessageRoute,
  invitesRoute,
  joinByInviteRoute,
  inviteLinkLandingRoute,
  allJoinRequestsRoute,
  searchRoute,
  keyboardShortcutsRoute,
  diagnosticsRoute,
  openSourceRoute,
  openSourceLicenseRoute,
  updateRoute,
  callRoute,
  incomingCallRoute,
  savedRoute,
  vaultRoute,
  arcadeRoute,
  terminalRoute,
]);

export function createAppRouter(context: RouterContext) {
  const memoryHistory = createMemoryHistory({ initialEntries: ["/"] });
  return createRouter({
    routeTree,
    history: memoryHistory,
    context,
  });
}

export type AppRouter = ReturnType<typeof createAppRouter>;

// Router type registration, without the Vite plugin.

declare module "@tanstack/react-router" {
  interface Register {
    router: AppRouter;
  }
}
