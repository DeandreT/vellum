@description('Workspace and ACA environment published by the tagged foundation.')
param workspaceId string
param environmentName string
param name string
param location string
@allowed(['redaction', 'alerts'])
param phase string
@description('Existing approved action group. Required when deploying alerts.')
param actionGroupId string = ''

@minValue(1)
param maxQueueDepth int
@minValue(1)
param maxQueueAgeSeconds int
@minValue(1)
param maxJobAgeSeconds int
@minValue(1)
param maxReadinessLatencySeconds int
@minValue(5)
@maxValue(30)
param contactDeadlineMinutes int = 5
@description('Opaque enrolled agent UUIDs expected to contact this environment. No names or printer IDs.')
@maxLength(250)
param expectedAgents array = []

var types = loadJsonContent('./telemetry/events.json')
var console = replace(replace(replace(loadTextContent('./telemetry/console.kql'), '__EVENTS__',
  string(concat(types.errors, types.measurements))), '__RECEIPTS__', string(types.receiptOutcomes)), '__RESTORE__',
  string(types.restoreOutcomes))
var system = replace(loadTextContent('./telemetry/system.kql'), '__TERMINAL__', string(types.terminalJobFailureReasons))

resource environment 'Microsoft.App/managedEnvironments@2025-01-01' existing = {
  name: environmentName
}
resource privacyRule 'Microsoft.Insights/dataCollectionRules@2023-03-11' = if (phase == 'redaction') {
  name: '${name}-redacted-console'
  location: location
  kind: 'WorkspaceTransforms'
  properties: {
    dataSources: {}
    destinations: {
      logAnalytics: [{ name: 'workspace', workspaceResourceId: workspaceId }]
    }
    dataFlows: [
      {
        streams: ['Microsoft-Table-ContainerAppConsoleLogs']
        destinations: ['workspace']
        transformKql: replace(replace(console, '__APP__', name), '\n', ' ')
      }
      {
        streams: ['Microsoft-Table-ContainerAppSystemLogs']
        destinations: ['workspace']
        transformKql: replace(system, '\n', ' ')
      }
    ]
  }
}
resource diagnostics 'Microsoft.Insights/diagnosticSettings@2021-05-01-preview' = if (phase == 'alerts') {
  scope: environment
  name: 'vellum-redacted-logs'
  properties: {
    workspaceId: workspaceId
    logAnalyticsDestinationType: 'Dedicated'
    logs: [
      { category: 'ContainerAppConsoleLogs', enabled: true }
      { category: 'ContainerAppSystemLogs', enabled: true }
    ]
  }
}

var readConsole = 'ContainerAppConsoleLogs | where EnvironmentName == "${environmentName}" | extend signal = parse_json(Log)'
var samples = '${readConsole} | where ContainerAppName == "${name}-worker" and tostring(signal.event) == "queue_sample"'
var rules = [
  {
    key: 'service-errors'
    title: 'Vellum service or platform errors'
    severity: 2
    query: join([
      readConsole
      '| where tostring(signal.event) in (dynamic(${string(types.errors)}))'
      '| project TimeGenerated'
      '| union (ContainerAppSystemLogs | where EnvironmentName == "${environmentName}" | project TimeGenerated)'
      '| summarize Value = count()'
    ], '\n')
    threshold: 0
  }
  {
    key: 'uncertain-receipts'
    title: 'Vellum uncertain print receipts'
    severity: 1
    query: '${readConsole} | where signal.event == "receipt_committed" and signal.outcome == "uncertain" | summarize Value = count()'
    threshold: 0
  }
  {
    key: 'queue-depth'
    title: 'Vellum durable print backlog'
    severity: 2
    query: '${samples} | summarize Value = max(tolong(signal.logical_queue_depth))'
    threshold: maxQueueDepth
  }
  {
    key: 'queue-age'
    title: 'Vellum oldest unsent outbox entry'
    severity: 2
    query: '${samples} | summarize Value = max(tolong(signal.oldest_pending_outbox_age_seconds))'
    threshold: maxQueueAgeSeconds
  }
  {
    key: 'job-age'
    title: 'Vellum oldest unfinished job, including held output'
    severity: 2
    query: '${samples} | summarize Value = max(tolong(signal.oldest_uncompleted_age_seconds))'
    threshold: maxJobAgeSeconds
  }
  {
    key: 'readiness-latency'
    title: 'Vellum job readiness latency'
    severity: 2
    query: '${readConsole} | where ContainerAppName == "${name}-worker" and signal.event == "ready_latency" | summarize Value = percentile(todouble(signal.ready_latency_seconds), 95)'
    threshold: maxReadinessLatencySeconds
  }
  {
    key: 'worker-silence'
    title: 'Vellum queue telemetry missing'
    severity: 2
    query: '${samples} | summarize Samples = count() | project Value = iff(Samples == 0, 1, 0)'
    threshold: 0
  }
  {
    key: 'agent-contact'
    title: 'Vellum enrolled agent contact missing'
    severity: 2
    query: join([
      'let seen = (${readConsole} | where ContainerAppName == "${name}-agent" and signal.event == "agent_heartbeat"'
      '  and TimeGenerated >= ago(${contactDeadlineMinutes}m) | distinct agent = tostring(signal.agent_id));'
      'print roster = dynamic(${string(expectedAgents)})'
      '| mv-expand agent = roster to typeof(string)'
      '| join kind=leftanti seen on agent'
      '| summarize Value = count()'
    ], '\n')
    threshold: 0
  }
  {
    key: 'restore-failure'
    title: 'Vellum isolated restore operation failed'
    severity: 1
    query: join([
      readConsole
      '| where (JobName == "${name}-recovery" or JobName startswith "${name}-recovery-") and signal.event == "restore_operation" and signal.outcome == "failed"'
      '| project TimeGenerated'
      '| union (ContainerAppSystemLogs | where EnvironmentName == "${environmentName}" and JobName == "${name}-recovery"'
      '  and Reason in~ (dynamic(${string(types.terminalJobFailureReasons)})) | project TimeGenerated)'
      '| summarize Value = count()'
    ], '\n')
    threshold: 0
  }
]

resource alert 'Microsoft.Insights/scheduledQueryRules@2023-12-01' = [for rule in rules: if (phase == 'alerts') {
  name: 'vellum-${rule.key}'
  location: location
  kind: 'LogAlert'
  properties: {
    displayName: rule.title
    enabled: rule.key != 'agent-contact' || !empty(expectedAgents)
    severity: rule.severity
    scopes: [workspaceId]
    evaluationFrequency: 'PT5M'
    windowSize: rule.key == 'agent-contact' ? (contactDeadlineMinutes > 15 ? 'PT30M' : 'PT15M') : 'PT5M'
    autoMitigate: true
    // A new synthetic-only environment may not yet have ingested its first record.
    skipQueryValidation: true
    criteria: {
      allOf: [{
        query: rule.query
        timeAggregation: 'Maximum'
        metricMeasureColumn: 'Value'
        operator: 'GreaterThan'
        threshold: rule.threshold
        failingPeriods: { numberOfEvaluationPeriods: 1, minFailingPeriodsToAlert: 1 }
      }]
    }
    actions: { actionGroups: [actionGroupId] }
  }
}]

output redactionRuleId string = resourceId('Microsoft.Insights/dataCollectionRules', '${name}-redacted-console')
