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
};

export type Messages = typeof en;
