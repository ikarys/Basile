import type { Messages } from "./en";

type PluralChoices = {
  zero?: string;
  one?: string;
  two?: string;
  few?: string;
  many?: string;
  other: string;
};

function plural(locale: "fr", n: number, choices: PluralChoices): string {
  const category = new Intl.PluralRules(locale).select(n);
  const template = choices[category] ?? choices.other;
  return template.replace("{n}", new Intl.NumberFormat(locale).format(n));
}

export const fr: Messages = {
  nav: {
    loading: "Chargement…",
    serverDidNotAnswer:
      "Le serveur n'a pas répondu. Vérifiez qu'il est en cours d'exécution, puis rechargez.",
    reload: "Recharger",
    signOut: "Se déconnecter",
    administrator: "Administrateur",
    operator: "Opérateur",
    viewer: "Lecteur",
    tools: "Outils",
    auditLog: "Journal d'audit",
    connections: "Connexions",
    auditAdminOnly:
      "Le journal d'audit est visible par les administrateurs uniquement.",
    connectionsAdminOnly:
      "Les connexions sont visibles par les administrateurs uniquement.",
    homeAriaLabel: "accueil",
  },
  home: {
    upWithLatency: (latency: string) => `En ligne, ${latency} ms`,
    up: "En ligne",
    notMonitored: "Non surveillé",
    noDescription: "Aucune description",
    comingIncidentAnalysisTitle: "Analyse d'incidents",
    comingIncidentAnalysisDescription:
      "Réunit les preuves autour d'une alerte et rédige un rapport avec la cause probable et le correctif.",
    comingAlertHygieneTitle: "Hygiène des alertes",
    comingAlertHygieneDescription:
      "Trouve les alertes qui réveillent pour rien, avec les chiffres pour le prouver.",
    comingTicketTriageTitle: "Tri de tickets",
    comingTicketTriageDescription:
      "Repère les tickets d'exploitation qui méritent un examen plus attentif et suggère comment éviter le prochain.",
    goodMorning: "Bonjour",
    goodAfternoon: "Bonjour",
    goodEvening: "Bonsoir",
    checkingTools: "Vérification de vos outils…",
    noToolsConnected: "Aucun outil n'est connecté",
    toolsNeedAttention: (downCount: number, total: number) => {
      const nf = new Intl.NumberFormat("fr");
      const rule = new Intl.PluralRules("fr").select(downCount);
      const down = nf.format(downCount);
      const all = nf.format(total);

      return rule === "one"
        ? `${down} outil sur ${all} nécessite une attention`
        : `${down} outils sur ${all} nécessitent une attention`;
    },
    yourToolAnswering: "Votre outil répond",
    allToolsAnswering: (count: number) =>
      plural("fr", count, {
        one: "L'outil répond",
        other: "Tous les {n} outils répondent",
      }),
    noToolsAnswering: "Aucun outil ne répond",
    toolStatusListLabel: "État des outils",
    toolStatusLabel: (name: string, status: string) => `${name} : ${status}`,
    checked: (time: string) => `Vérifié ${time}`,
    yourTools: "Vos outils",
    toolsLoadError:
      "Impossible de charger vos outils. Réessayez dans un instant.",
    noToolsConnectedEmpty: "Aucun outil n'est connecté.",
    noToolsConnectedEmptyDetail:
      "Un administrateur ajoute les outils dans le fichier d'outils (TOOLS_FILE). Chacun apparaît ici avec son état en direct.",
    comingNext: "À venir dans ce portail",
  },
  audit: {
    signedIn: "Connexion",
    signInRefused: "Connexion refusée",
    signedOut: "Déconnexion",
    accessDenied: "Accès refusé",
    modelTest: "Test du modèle",
    allowed: "Autorisé",
    refused: "Refusé",
    failed: "Échec",
    detailsFor: (action: string) => `Détails pour ${action}`,
    eventId: (id: string) => `Identifiant de l'événement : ${id}`,
    auditLogFor: (name: string) => `Journal d'audit pour ${name}`,
    auditLog: "Journal d'audit",
    auditLogDescription:
      "Chaque connexion et action sur le portail, du plus récent au plus ancien. Les entrées ne peuvent pas être modifiées ni supprimées.",
    personLabel: "Personne (identifiant utilisateur exact)",
    actionFilterLabel: "Action (par exemple auth.login)",
    filter: "Filtrer",
    clear: "Effacer",
    when: "Quand",
    who: "Qui",
    what: "Quoi",
    on: "Sur",
    result: "Résultat",
    auditLoadError:
      "Impossible de charger le journal d'audit. Réessayez.",
    tryAgain: "Réessayer",
    noMatchingEntries: "Aucune entrée ne correspond à ces filtres.",
    showOlderEntries: "Afficher les entrées plus anciennes",
  },
  connections: {
    modelTestFailed: "Le test du modèle a échoué. Réessayez dans un instant.",
    title: "Connexions",
    description:
      "La passerelle IA et les sources de données avec lesquelles cette plateforme communique, vérifiées en direct.",
    connectionsLoadError:
      "Impossible de vérifier les connexions. Réessayez dans un instant.",
    aiGateway: "Passerelle IA",
    notConfigured: "Non configuré",
    notConfiguredDetail:
      "Définissez LLM_BASE_URL et LLM_MODEL pour activer les fonctions IA. Toute passerelle compatible OpenAI fonctionne (LiteLLM, vLLM, OpenAI…).",
    answeringWithLatency: (latency: string) => `En ligne, ${latency} ms`,
    modelsAvailable: (n: number) =>
      plural("fr", n, {
        one: "{n} modèle disponible",
        other: "{n} modèles disponibles",
      }),
    modelNotListed:
      "Le modèle configuré n'est pas dans la liste de la passerelle.",
    testing: "Test en cours…",
    testModel: "Tester le modèle",
    tokensReply: (
      latency: string,
      prompt: string,
      completion: string,
      reply: string,
    ) =>
      `Répondu en ${latency} ms, ${prompt} + ${completion} jetons. Réponse : ${reply}`,
    testRecorded: "Ce test est enregistré dans le journal d'audit.",
    noConnectionData: "Aucune donnée de connexion.",
    dataSources: "Sources de données",
    dataSourcesDescription:
      "Serveurs MCP listés dans le fichier de serveurs MCP (MCP_FILE). Activez ou désactivez-les dans ce fichier.",
    noDataSources: "Aucune source de données n'est connectée.",
    noDataSourcesDetail:
      "Ajoutez Grafana, Loki, Elasticsearch, VictoriaMetrics, Dynatrace, AWS, Azure, Opsgenie, PagerDuty… en tant que serveurs MCP dans le fichier de serveurs MCP.",
    upWithTools: (n: number) =>
      plural("fr", n, {
        one: "En ligne, {n} outil",
        other: "En ligne, {n} outils",
      }),
    showTools: "Afficher les outils",
    noTools: "Aucun outil.",
    noDataSourceData: "Aucune donnée de source de données.",
    aiUsageLast7Days: "Utilisation de l'IA, 7 derniers jours",
    usageLoadError: "Impossible de charger l'utilisation.",
    calls: "Appels",
    tokensIn: "Jetons entrants",
    tokensOut: "Jetons sortants",
    person: "Personne",
    tool: "Outil",
    noAiCalls: "Aucun appel IA dans les 7 derniers jours.",
    noUsageData: "Aucune donnée d'utilisation.",
  },
  signIn: {
    signedOutTitle: "Vous êtes déconnecté",
    noAccessTitle: "Votre compte n'a pas encore d'accès",
    defaultTitle: "Les outils ops de votre équipe, au même endroit",
    signedOutBody: "Reconnectez-vous quand vous avez besoin du portail.",
    noAccessBody:
      "Vous êtes connecté, mais votre compte n'est dans aucun groupe qui accorde l'accès. Demandez à votre administrateur plateforme de vous ajouter, puis reconnectez-vous.",
    defaultBody:
      "Analyse d'incidents, hygiène des alertes et tri de tickets pour les ingénieurs on-call. Connectez-vous avec votre compte entreprise pour continuer.",
    signInAgain: "Se reconnecter",
    signIn: "Se connecter",
  },
  errors: {
    unauthenticated: "Vous n'êtes pas connecté. Connectez-vous pour continuer.",
    forbidden:
      "Vous n'avez pas la permission de faire cela. Demandez l'accès à un administrateur.",
    internal:
      "Un problème est survenu sur le serveur. Réessayez, et contactez un administrateur si le problème persiste.",
    llm_not_configured:
      "La passerelle IA n'est pas configurée. Définissez LLM_BASE_URL et LLM_MODEL, puis réessayez.",
    login_failed:
      "La connexion a échoué. Vérifiez vos identifiants et réessayez.",
    invalid_login_state:
      "L'état de connexion n'est plus valide. Commencez une nouvelle connexion.",
    invalid_locale:
      "La langue sélectionnée n'est pas prise en charge. Choisissez l'anglais ou le français.",
    unknown:
      "Un problème est survenu. Rechargez la page, et contactez un administrateur si le problème persiste.",
  },
  common: {
    languageLabel: "Langue",
    checkAgain: "Vérifier à nouveau",
    notAnswering: "Sans réponse",
    justNow: "à l'instant",
    secondsAgo: (seconds: number) =>
      `il y a ${new Intl.NumberFormat("fr").format(seconds)} s`,
    minutesAgo: (minutes: number) =>
      `il y a ${new Intl.NumberFormat("fr").format(minutes)} min`,
    hoursAgo: (hours: number) =>
      `il y a ${new Intl.NumberFormat("fr").format(hours)} h`,
    yesterday: "hier",
  },
};
