{{- define "alert-sleuth.name" -}}
{{- .Chart.Name -}}
{{- end }}

{{- define "alert-sleuth.fullname" -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{- define "alert-sleuth.labels" -}}
app.kubernetes.io/name: {{ include "alert-sleuth.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/version: {{ .Chart.AppVersion | quote }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version }}
{{- end }}

{{- define "alert-sleuth.selectorLabels" -}}
app.kubernetes.io/name: {{ include "alert-sleuth.name" . }}
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "alert-sleuth.serviceAccountName" -}}
{{- if .Values.serviceAccount.name -}}
{{- .Values.serviceAccount.name -}}
{{- else -}}
{{- include "alert-sleuth.fullname" . -}}
{{- end -}}
{{- end }}

{{- define "alert-sleuth.existingSecret" -}}
{{- required "existingSecret is required" .Values.existingSecret -}}
{{- end }}

{{- define "alert-sleuth.configName" -}}
{{- printf "%s-config" (include "alert-sleuth.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end }}

{{- define "alert-sleuth.migrateJobName" -}}
{{- printf "%s-migrate" (include "alert-sleuth.fullname" .) | trunc 63 | trimSuffix "-" -}}
{{- end }}

# Centralize config so the checksum and ConfigMap cannot drift.
{{- define "alert-sleuth.configData" -}}
{{- $cfg := .Values.config -}}
{{- $publicUrl := required "config.publicUrl is required" $cfg.publicUrl -}}
{{- $oidcIssuerUrl := required "config.oidcIssuerUrl is required" $cfg.oidcIssuerUrl -}}
PUBLIC_URL: {{ $publicUrl | quote }}
OIDC_ISSUER_URL: {{ $oidcIssuerUrl | quote }}
WEB_DIR: "/app/web"
RUST_LOG: {{ $cfg.rustLog | default "info" | quote }}
{{- if $cfg.oidcScopes }}
OIDC_SCOPES: {{ $cfg.oidcScopes | quote }}
{{- end }}
{{- if $cfg.oidcGroupsClaim }}
OIDC_GROUPS_CLAIM: {{ $cfg.oidcGroupsClaim | quote }}
{{- end }}
{{- if $cfg.platformAdminGroups }}
PLATFORM_ADMIN_GROUPS: {{ $cfg.platformAdminGroups | quote }}
{{- end }}
{{- if $cfg.authSources }}
AUTH_SOURCES: {{ $cfg.authSources | quote }}
{{- end }}
{{- $clientIpHeader := $cfg.clientIpHeader | default (ternary "X-Forwarded-For" "" .Values.ingress.enabled) }}
{{- if $clientIpHeader }}
CLIENT_IP_HEADER: {{ $clientIpHeader | quote }}
{{- end }}
{{- if $cfg.readOnlyMode }}
READ_ONLY_MODE: {{ $cfg.readOnlyMode | quote }}
{{- end }}
{{- if $cfg.agentWorkers }}
AGENT_WORKERS: {{ $cfg.agentWorkers | quote }}
{{- end }}
{{- if $cfg.sessionTtlHours }}
SESSION_TTL_HOURS: {{ $cfg.sessionTtlHours | quote }}
{{- end }}
{{- if $cfg.llmBaseUrl }}
LLM_BASE_URL: {{ $cfg.llmBaseUrl | quote }}
{{- end }}
{{- if $cfg.llmModel }}
LLM_MODEL: {{ $cfg.llmModel | quote }}
{{- end }}
{{- if $cfg.llmMaxTokens }}
LLM_MAX_TOKENS: {{ $cfg.llmMaxTokens | quote }}
{{- end }}
{{- if $cfg.llmTimeoutSecs }}
LLM_TIMEOUT_SECS: {{ $cfg.llmTimeoutSecs | quote }}
{{- end }}
{{- if .Values.tools }}
TOOLS_FILE: "/etc/alert-sleuth/tools.yaml"
tools.yaml: {{ .Values.tools | quote }}
{{- end }}
{{- if .Values.mcp }}
MCP_FILE: "/etc/alert-sleuth/mcp.yaml"
mcp.yaml: {{ .Values.mcp | quote }}
{{- end }}
{{- end }}
