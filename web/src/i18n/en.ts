type PluralChoices = {
  zero?: string;
  one?: string;
  two?: string;
  few?: string;
  many?: string;
  other: string;
};

function plural(locale: "en", n: number, choices: PluralChoices): string {
  const category = new Intl.PluralRules(locale).select(n);
  const template = choices[category] ?? choices.other;
  return template.replace("{n}", new Intl.NumberFormat(locale).format(n));
}

export const en = {
  nav: {
    loading: "Loading…",
    serverDidNotAnswer:
      "The server did not answer. Check that it is running, then reload.",
    reload: "Reload",
    signOut: "Sign out",
    administrator: "Administrator",
    operator: "Operator",
    viewer: "Viewer",
    tools: "Tools",
    auditLog: "Audit log",
    connections: "Connections",
    auditAdminOnly: "The audit log is visible to administrators only.",
    connectionsAdminOnly: "Connections are visible to administrators only.",
    homeAriaLabel: "home",
    everyone: "Everyone",
    platform: "Platform",
    mcpTools: "MCP tools",
    teams: "Teams",
    teamsAdminOnly: "Teams are managed by platform administrators only.",
    mcpToolsAdminOnly: "MCP tools are visible to platform and team administrators only.",
    ask: "Ask",
    history: "History",
  },
  home: {
    upWithLatency: (latency: string) => `Up, ${latency} ms`,
    up: "Up",
    notMonitored: "Not monitored",
    noDescription: "No description",
    comingIncidentAnalysisTitle: "Incident analysis",
    comingIncidentAnalysisDescription:
      "Gathers the evidence around an alert and drafts a report with likely cause and fix.",
    comingAlertHygieneTitle: "Alert hygiene",
    comingAlertHygieneDescription:
      "Finds the alerts that wake people up for nothing, with the numbers to prove it.",
    comingTicketTriageTitle: "Ticket triage",
    comingTicketTriageDescription:
      "Spots the run tickets worth a closer look and suggests how to prevent the next one.",
    goodMorning: "Good morning",
    goodAfternoon: "Good afternoon",
    goodEvening: "Good evening",
    checkingTools: "Checking your tools…",
    noToolsConnected: "No tools are connected yet",
    toolsNeedAttention: (downCount: number, total: number) => {
      const nf = new Intl.NumberFormat("en");
      const rule = new Intl.PluralRules("en").select(downCount);
      const down = nf.format(downCount);
      const all = nf.format(total);

      return rule === "one"
        ? `${down} of ${all} tool needs attention`
        : `${down} of ${all} tools need attention`;
    },
    yourToolAnswering: "Your tool is answering",
    allToolsAnswering: (count: number) =>
      plural("en", count, {
        one: "All {n} tool is answering",
        other: "All {n} tools are answering",
      }),
    noToolsAnswering: "No tools are answering",
    toolStatusListLabel: "Tool status",
    toolStatusLabel: (name: string, status: string) => `${name}: ${status}`,
    checked: (time: string) => `Checked ${time}`,
    yourTools: "Your tools",
    toolsLoadError: "Could not load your tools. Check again in a moment.",
    noToolsConnectedEmpty: "No tools are connected yet.",
    noToolsConnectedEmptyDetail:
      "An administrator adds tools in the tools file (TOOLS_FILE). Each one appears here with its live status.",
    comingNext: "Coming next to this portal",
  },
  audit: {
    signedIn: "Signed in",
    signInRefused: "Sign-in refused",
    signedOut: "Signed out",
    accessDenied: "Access denied",
    modelTest: "Model test",
    allowed: "Allowed",
    refused: "Refused",
    failed: "Failed",
    detailsFor: (action: string) => `Details for ${action}`,
    eventId: (id: string) => `Event ID: ${id}`,
    auditLogFor: (name: string) => `Audit log for ${name}`,
    auditLog: "Audit log",
    auditLogDescription:
      "Every sign-in and action on the portal, newest first. Entries cannot be edited or deleted.",
    personLabel: "Person (exact user ID)",
    actionFilterLabel: "Action (for example auth.login)",
    filter: "Filter",
    clear: "Clear",
    when: "When",
    who: "Who",
    what: "What",
    on: "On",
    result: "Result",
    auditLoadError: "Could not load the audit log. Try again.",
    tryAgain: "Try again",
    noMatchingEntries: "No entries match these filters.",
    showOlderEntries: "Show older entries",
  },
  connections: {
    modelTestFailed: "The model test failed. Check again in a moment.",
    title: "Connections",
    description:
      "The AI gateway and data sources this platform talks to, checked live.",
    connectionsLoadError:
      "Could not check the connections. Check again in a moment.",
    aiGateway: "AI gateway",
    notConfigured: "Not configured",
    notConfiguredDetail:
      "Set LLM_BASE_URL and LLM_MODEL to turn on AI features. Any OpenAI-compatible gateway works (LiteLLM, vLLM, OpenAI…).",
    answeringWithLatency: (latency: string) => `Answering, ${latency} ms`,
    modelsAvailable: (n: number) =>
      plural("en", n, {
        one: "{n} model available",
        other: "{n} models available",
      }),
    modelNotListed: "The configured model is not in the gateway's list.",
    testing: "Testing…",
    testModel: "Test the model",
    tokensReply: (
      latency: string,
      prompt: string,
      completion: string,
      reply: string,
    ) =>
      `Answered in ${latency} ms, ${prompt} + ${completion} tokens. Reply: ${reply}`,
    testRecorded: "This test is recorded in the audit log.",
    noConnectionData: "No connection data.",
    dataSources: "Data sources",
    dataSourcesDescription:
      "MCP servers listed in the MCP servers file (MCP_FILE). Turn one on or off there.",
    noDataSources: "No data sources are connected yet.",
    noDataSourcesDetail:
      "Add Grafana, Loki, Elasticsearch, VictoriaMetrics, Dynatrace, AWS, Azure, Opsgenie, PagerDuty… as MCP servers in the MCP servers file.",
    upWithTools: (n: number) =>
      plural("en", n, {
        one: "Up, {n} tool",
        other: "Up, {n} tools",
      }),
    showTools: "Show tools",
    noTools: "No tools.",
    noDataSourceData: "No data source data.",
    aiUsageLast7Days: "AI usage, last 7 days",
    usageLoadError: "Could not load usage.",
    calls: "Calls",
    tokensIn: "Tokens in",
    tokensOut: "Tokens out",
    person: "Person",
    tool: "Tool",
    noAiCalls: "No AI calls in the last 7 days.",
    noUsageData: "No usage data.",
  },
  signIn: {
    signedOutTitle: "You are signed out",
    noAccessTitle: "Your account has no access yet",
    defaultTitle: "Your team's ops tools, in one place",
    signedOutBody: "Sign in again when you need the portal.",
    noAccessBody:
      "You are signed in, but your account is not in a group that grants access. Ask your platform administrator to add you, then sign in again.",
    defaultBody:
      "Incident analysis, alert hygiene and ticket triage for on-call engineers. Sign in with your company account to continue.",
    signInAgain: "Sign in again",
    signIn: "Sign in",
    orSeparator: "or",
    signInWithSso: "Sign in with single sign-on",
    username: "Username",
    password: "Password",
    signInLocal: "Sign in",
    signingIn: "Signing in…",
  },
  setPassword: {
    title: "Choose a password",
    body: "Pick a password for your account. This link works once.",
    newPassword: "New password",
    confirmPassword: "Confirm password",
    submit: "Set password",
    saving: "Saving…",
    mismatch: "The two passwords do not match.",
    tooShort: "Use at least 12 characters.",
    tooLong: "Use at most 256 characters.",
    missingLink: "This link is incomplete. Ask an administrator for a new one.",
    done: "Password set. You can sign in now.",
    goToSignIn: "Go to sign in",
  },
  teams: {
    title: "Teams",
    description:
      "Teams group people. A team gets its role from identity-provider groups, from local accounts, or both.",
    loadError: "Could not load teams. Try again.",
    teamName: "Team name",
    create: "Create team",
    noTeams: "No teams yet.",
    deleteTeam: "Delete team",
    confirmDelete: (name: string) => `Delete the team "${name}"? Its roster and tool layers go with it.`,
    groups: "Identity-provider groups",
    groupsHint: "Everyone in the group gets the role in this team.",
    group: "Group",
    role: "Role",
    addGroup: "Add group",
    members: "Local account members",
    account: "Account",
    addMember: "Add member",
    remove: "Remove",
    save: "Save",
    saving: "Saving…",
    saved: "Saved.",
    roles: { viewer: "Viewer", operator: "Operator", team_admin: "Team admin" },
    accounts: "Local accounts",
    accountsDescription:
      "Accounts that sign in with a password. Creating one gives a one-time link to set it.",
    username: "Username",
    usernameHint: "2 to 64 characters: a-z, 0-9, dot, underscore, dash.",
    displayName: "Display name",
    email: "Email (optional)",
    createAccount: "Create account",
    noAccounts: "No local accounts yet.",
    passwordSet: "Password set",
    awaitingPassword: "Awaiting password",
    platformAdmin: "Platform admin",
    resetLink: "New link",
    deleteAccount: "Delete",
    confirmDeleteAccount: (name: string) => `Delete the account ${name}? Its link stops working and the person loses access.`,
    linkTitle: (username: string) => `Set-password link for ${username}`,
    linkShownOnce: "Shown once. Copy it now and send it to the person; it is not stored.",
    copy: "Copy link",
    copied: "Copied",
    dismiss: "Done",
  },
  mcp: {
    title: "MCP tools",
    description:
      "Choose which tools of each data source agents may call. A team can only narrow the platform ceiling.",
    source: "Source",
    scope: "Applies to",
    ceiling: "Platform ceiling",
    noSources: "No data sources are connected yet.",
    loadError: "Could not load the tools. Is the source answering?",
    categories: "Categories",
    categoryNames: { read: "Read-only", write: "Write", destructive: "Destructive" },
    toolName: "Tool",
    category: "Category",
    state: "On",
    newBadge: "new",
    newHint: "Not reviewed yet. It stays off until an administrator reviews it.",
    reviewed: "Reviewed",
    markReviewed: "Mark reviewed",
    hintedAs: (c: string) => `The server declares: ${c}`,
    noTools: "This source lists no tools.",
  },
  ask: {
    title: "Ask the detective",
    description:
      "Describe what you want to understand. The agent searches the sources you enable and answers with the evidence it found.",
    team: "Team",
    question: "Your question",
    followUp: "Your follow-up",
    placeholder: "For example: why did checkout latency spike around 14:00?",
    counter: (used: string, max: string) => `${used} / ${max}`,
    send: "Send",
    sending: "Sending…",
    stop: "Stop",
    stopping: "Stopping…",
    viewerOnly: "Operators ask questions. Ask a team operator to run this for you; you can read the team's conversations in History.",
  },
  caseView: {
    streamLost: "Lost the live connection. Reload the page to see the latest state.",
    loadError: "Could not load this conversation.",
    thinking: "Thinking…",
    querying: (name: string) => `Querying ${name}…`,
    toolCalls: (n: number) => (n === 1 ? "1 tool call" : `${n} tool calls`),
    turnSummary: (calls: string, seconds: string, tokens: string) =>
      `${calls} · ${seconds} s · ${tokens} tokens`,
    noCalls: "No tool called",
    turnEnded: {
      failed: "This turn failed.",
      cancelled: "This turn was stopped.",
      budget_exhausted: "This turn ran out of budget.",
    },
    outcomePending: "no result",
    outcomeResult: (chars: string) => `returned ${chars} characters`,
    outcomeRepeat: "earlier evidence reused",
    outcomeRejected: (reason: string) => `not run: ${reason}`,
    outcomeError: (message: string) => `failed: ${message}`,
    connectors: "Connectors",
    connectorsHint: "Sources the agent may query on your next turn. All are off until you enable them.",
    connectorsRemoved: (ids: string) => `No longer available, turned off: ${ids}`,
    noConnectors: "No connector is available to this team.",
    manageConnectors: "Manage MCP tools",
    sources: "Sources",
    noSources: "No source consulted yet.",
    timeline: "Timeline",
    noTimeline: "Nothing has happened yet.",
    askedWith: (names: string) => `Question asked, connectors: ${names}`,
    askedWithout: "Question asked, no connector",
    called: (name: string) => `Called ${name}`,
    rejected: (name: string) => `${name} was rejected`,
    failed: (name: string) => `${name} failed`,
    answered: "Answer given",
    endedCancelled: "Turn cancelled",
    endedFailed: "Turn failed",
    endedBudget: "Turn out of budget",
    viewRaw: "View raw",
    hideRaw: "Hide raw",
    loadingRaw: "Loading…",
    truncated: "truncated",
    chars: (n: string) => `${n} characters`,
    statuses: {
      queued: "Queued",
      running: "Running",
      succeeded: "Done",
      failed: "Failed",
      cancelled: "Cancelled",
      budget_exhausted: "Budget exhausted",
    },
    anotherStatus: "Unknown",
  },
  history: {
    title: "History",
    description: "Questions asked in your teams, newest first.",
    loadError: "Could not load the history.",
    empty: "No questions yet.",
    team: "Team",
    status: "Status",
    date: "Date",
    question: "Question",
  },
  errors: {
    unauthenticated: "You are not signed in. Sign in to continue.",
    forbidden:
      "You do not have permission to do that. Ask an administrator for access.",
    internal:
      "Something went wrong on the server. Try again, and contact an administrator if it keeps happening.",
    llm_not_configured:
      "The AI gateway is not configured. Set LLM_BASE_URL and LLM_MODEL, then try again.",
    login_failed: "Sign-in failed. Check your credentials and try again.",
    invalid_login_state:
      "The sign-in state is no longer valid. Start a new sign-in.",
    invalid_locale:
      "The selected language is not supported. Choose English or French.",
    invalid_credentials: "Wrong username or password.",
    too_many_attempts: "Too many attempts. Wait a few minutes, then try again.",
    invalid_token: "This link is invalid or already used. Ask an administrator for a new one.",
    password_too_short: "The password is too short (12 characters minimum).",
    password_too_long: "The password is too long (256 characters maximum).",
    invalid_input: "Some of the values are not valid. Check them and try again.",
    already_exists: "That name is already taken.",
    local_auth_disabled: "Local sign-in is off on this server (AUTH_SOURCES), so a password link would not work.",
    cannot_delete_self: "You cannot delete your own account.",
    account_has_cases: "This account has opened cases, so it is kept for the history.",
    not_found: "That item no longer exists. Reload the page.",
    exceeds_ceiling: "A team cannot allow what the platform ceiling keeps off.",
    already_finished: "This run has already finished.",
    connector_not_allowed: "One of the selected connectors is not available to this team. Reload the page and choose again.",
    run_in_progress: "The previous turn is still running. Wait for it to finish or stop it.",
    unknown:
      "Something went wrong. Reload the page, and contact an administrator if it keeps happening.",
  },
  common: {
    languageLabel: "Language",
    checkAgain: "Check again",
    notAnswering: "Not answering",
    justNow: "just now",
    secondsAgo: (seconds: number) =>
      `${new Intl.NumberFormat("en").format(seconds)} s ago`,
    minutesAgo: (minutes: number) =>
      `${new Intl.NumberFormat("en").format(minutes)} min ago`,
    hoursAgo: (hours: number) =>
      `${new Intl.NumberFormat("en").format(hours)} h ago`,
    yesterday: "yesterday",
  },
  rail: {
    close: "Close panel",
  },
  answer: {
    unsupported: "Unsupported citation: this claim is not backed by the cited source",
    source: (n: number) => `Source ${n}`,
  },
};

export type Messages = typeof en;
