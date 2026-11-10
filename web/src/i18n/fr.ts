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
    everyone: "Tout le monde",
    platform: "Plateforme",
    mcpTools: "Outils MCP",
    teams: "Équipes",
    teamsAdminOnly: "Les équipes sont gérées par les administrateurs de la plateforme uniquement.",
    mcpToolsAdminOnly: "Les outils MCP sont visibles par les administrateurs de la plateforme et d'équipe uniquement.",
    ask: "Demander",
    history: "Historique",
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
      `Répondu en ${latency} ms, ${prompt} + ${completion} tokens. Réponse : ${reply}`,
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
    orSeparator: "ou",
    signInWithSso: "Se connecter avec l'authentification unique",
    username: "Nom d'utilisateur",
    password: "Mot de passe",
    signInLocal: "Se connecter",
    signingIn: "Connexion…",
  },
  setPassword: {
    title: "Choisissez un mot de passe",
    body: "Choisissez un mot de passe pour votre compte. Ce lien ne fonctionne qu'une fois.",
    newPassword: "Nouveau mot de passe",
    confirmPassword: "Confirmer le mot de passe",
    submit: "Définir le mot de passe",
    saving: "Enregistrement…",
    mismatch: "Les deux mots de passe ne correspondent pas.",
    tooShort: "Utilisez au moins 12 caractères.",
    tooLong: "Utilisez au plus 256 caractères.",
    missingLink: "Ce lien est incomplet. Demandez-en un nouveau à un administrateur.",
    done: "Mot de passe défini. Vous pouvez vous connecter.",
    goToSignIn: "Aller à la connexion",
  },
  teams: {
    title: "Équipes",
    description:
      "Les équipes regroupent les personnes. Une équipe reçoit ses rôles des groupes du fournisseur d'identité, de comptes locaux, ou des deux.",
    loadError: "Impossible de charger les équipes. Réessayez.",
    teamName: "Nom de l'équipe",
    create: "Créer l'équipe",
    noTeams: "Aucune équipe pour l'instant.",
    deleteTeam: "Supprimer l'équipe",
    confirmDelete: (name: string) => `Supprimer l'équipe « ${name} » ? Ses membres et ses réglages d'outils partent avec elle.`,
    groups: "Groupes du fournisseur d'identité",
    groupsHint: "Toute personne du groupe reçoit ce rôle dans l'équipe.",
    group: "Groupe",
    role: "Rôle",
    addGroup: "Ajouter un groupe",
    members: "Membres avec compte local",
    account: "Compte",
    addMember: "Ajouter un membre",
    remove: "Retirer",
    save: "Enregistrer",
    saving: "Enregistrement…",
    saved: "Enregistré.",
    roles: { viewer: "Lecteur", operator: "Opérateur", team_admin: "Admin d'équipe" },
    accounts: "Comptes locaux",
    accountsDescription:
      "Comptes qui se connectent avec un mot de passe. La création donne un lien à usage unique pour le définir.",
    username: "Nom d'utilisateur",
    usernameHint: "2 à 64 caractères : a-z, 0-9, point, tiret bas, tiret.",
    displayName: "Nom affiché",
    email: "E-mail (facultatif)",
    createAccount: "Créer le compte",
    noAccounts: "Aucun compte local pour l'instant.",
    passwordSet: "Mot de passe défini",
    awaitingPassword: "En attente du mot de passe",
    platformAdmin: "Admin plateforme",
    resetLink: "Nouveau lien",
    deleteAccount: "Supprimer",
    confirmDeleteAccount: (name: string) => `Supprimer le compte ${name} ? Son lien et ses sessions cessent de fonctionner.`,
    linkTitle: (username: string) => `Lien de définition du mot de passe pour ${username}`,
    linkShownOnce: "Affiché une seule fois. Copiez-le maintenant et transmettez-le à la personne ; il n'est pas conservé.",
    copy: "Copier le lien",
    copied: "Copié",
    dismiss: "Terminé",
  },
  mcp: {
    title: "Outils MCP",
    description:
      "Choisissez les outils de chaque source de données que les agents peuvent appeler. Une équipe ne peut que restreindre le plafond de la plateforme.",
    source: "Source",
    scope: "S'applique à",
    ceiling: "Plafond de la plateforme",
    noSources: "Aucune source de données n'est connectée pour l'instant.",
    loadError: "Impossible de charger les outils. La source répond-elle ?",
    categories: "Catégories",
    categoryNames: { read: "Lecture seule", write: "Écriture", destructive: "Destructif" },
    toolName: "Outil",
    category: "Catégorie",
    state: "Activé",
    newBadge: "nouveau",
    newHint: "Pas encore revu. Il reste désactivé jusqu'à la revue par un administrateur.",
    reviewed: "Revu",
    markReviewed: "Marquer comme revu",
    hintedAs: (c: string) => `Le serveur déclare : ${c}`,
    noTools: "Cette source ne liste aucun outil.",
  },
  ask: {
    title: "Interroger le détective",
    description:
      "Décrivez ce que vous voulez comprendre. L'agent cherche dans les sources que vous activez et répond avec les preuves trouvées.",
    team: "Équipe",
    question: "Votre question",
    followUp: "Votre relance",
    placeholder: "Par exemple : pourquoi la latence du paiement a-t-elle grimpé vers 14 h ?",
    counter: (used: string, max: string) => `${used} / ${max}`,
    send: "Envoyer",
    sending: "Envoi…",
    stop: "Arrêter",
    stopping: "Arrêt…",
    viewerOnly: "Les opérateurs posent les questions. Demandez à un opérateur de l'équipe de le faire ; vous pouvez lire les conversations de l'équipe dans l'historique.",
  },
  caseView: {
    streamLost: "Connexion en direct perdue. Rechargez la page pour voir l'état à jour.",
    loadError: "Impossible de charger cette conversation.",
    thinking: "Réflexion…",
    querying: (name: string) => `Interrogation de ${name}…`,
    toolCalls: (n: number) => (n <= 1 ? `${n} appel d'outil` : `${n} appels d'outils`),
    turnSummary: (calls: string, seconds: string, tokens: string) =>
      `${calls} · ${seconds} s · ${tokens} tokens`,
    noCalls: "Aucun outil appelé",
    turnEnded: {
      failed: "Ce tour a échoué.",
      cancelled: "Ce tour a été arrêté.",
      budget_exhausted: "Ce tour a épuisé son budget.",
    },
    outcomePending: "pas de résultat",
    outcomeResult: (chars: string) => `${chars} caractères renvoyés`,
    outcomeRepeat: "preuve précédente réutilisée",
    outcomeRejected: (reason: string) => `non exécuté : ${reason}`,
    outcomeError: (message: string) => `échec : ${message}`,
    connectors: "Connecteurs",
    connectorsHint: "Sources que l'agent peut interroger au prochain tour. Tout est désactivé tant que vous ne l'activez pas.",
    connectorsRemoved: (ids: string) => `Plus disponible, désactivé : ${ids}`,
    noConnectors: "Aucun connecteur n'est disponible pour cette équipe.",
    manageConnectors: "Gérer les outils MCP",
    sources: "Sources",
    noSources: "Aucune source consultée pour l'instant.",
    timeline: "Chronologie",
    noTimeline: "Rien ne s'est encore passé.",
    askedWith: (names: string) => `Question posée, connecteurs : ${names}`,
    askedWithout: "Question posée, aucun connecteur",
    called: (name: string) => `${name} appelé`,
    rejected: (name: string) => `${name} refusé`,
    failed: (name: string) => `${name} a échoué`,
    answered: "Réponse donnée",
    endedCancelled: "Tour annulé",
    endedFailed: "Tour en échec",
    endedBudget: "Budget du tour épuisé",
    viewRaw: "Voir le brut",
    hideRaw: "Masquer le brut",
    loadingRaw: "Chargement…",
    truncated: "tronqué",
    chars: (n: string) => `${n} caractères`,
    statuses: {
      queued: "En file",
      running: "En cours",
      succeeded: "Terminé",
      failed: "Échec",
      cancelled: "Annulé",
      budget_exhausted: "Budget épuisé",
    },
    anotherStatus: "Inconnu",
  },
  history: {
    title: "Historique",
    description: "Questions posées dans vos équipes, les plus récentes d'abord.",
    loadError: "Impossible de charger l'historique.",
    empty: "Aucune question pour l'instant.",
    team: "Équipe",
    status: "Statut",
    date: "Date",
    question: "Question",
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
    invalid_credentials: "Nom d'utilisateur ou mot de passe incorrect.",
    too_many_attempts: "Trop de tentatives. Attendez quelques minutes, puis réessayez.",
    invalid_token: "Ce lien est invalide ou déjà utilisé. Demandez-en un nouveau à un administrateur.",
    password_too_short: "Le mot de passe est trop court (12 caractères minimum).",
    password_too_long: "Le mot de passe est trop long (256 caractères maximum).",
    invalid_input: "Certaines valeurs ne sont pas valides. Vérifiez-les et réessayez.",
    already_exists: "Ce nom est déjà pris.",
    local_auth_disabled: "La connexion locale est désactivée sur ce serveur (AUTH_SOURCES) : un lien de mot de passe ne fonctionnerait pas.",
    cannot_delete_self: "Vous ne pouvez pas supprimer votre propre compte.",
    account_has_cases: "Ce compte a ouvert des enquêtes : il est conservé pour l'historique.",
    not_found: "Cet élément n'existe plus. Rechargez la page.",
    exceeds_ceiling: "Une équipe ne peut pas autoriser ce que le plafond de la plateforme interdit.",
    already_finished: "Cette exécution est déjà terminée.",
    connector_not_allowed: "Un des connecteurs choisis n'est pas disponible pour cette équipe. Rechargez la page et choisissez à nouveau.",
    run_in_progress: "Le tour précédent est encore en cours. Attendez sa fin ou arrêtez-le.",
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
  rail: {
    close: "Fermer le panneau",
  },
  answer: {
    unsupported: "Citation non étayée : cette affirmation n’est pas soutenue par la source citée",
    source: (n: number) => `Source ${n}`,
  },
};
