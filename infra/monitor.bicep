@description('Existing workspace in the approved workload resource group.')
param workspaceName string
@description('An existing, approved Azure Monitor action group resource ID.')
param actionGroupId string
param location string

resource workspace 'Microsoft.OperationalInsights/workspaces@2023-09-01' existing = {
  name: workspaceName
}

var rules = [
  {
    key: 'service-errors'
    title: 'Vellum dependency or queue errors'
    severity: 2
    query: '''
ContainerAppConsoleLogs
| extend fields = parse_json(Log).fields
| where tostring(fields.event) in (
    "service_dependency_failed", "outbox_iteration_failed", "queue_consume_failed",
    "queue_receive_failed", "queue_message_quarantined", "postgres_identity_refresh_failed",
    "entra_keys_refresh_failed")
| summarize Events = count()
'''
  }
  {
    key: 'uncertain-receipts'
    title: 'Vellum uncertain print receipts'
    severity: 1
    query: '''
ContainerAppConsoleLogs
| extend fields = parse_json(Log).fields
| where tostring(fields.event) == "receipt_committed" and tostring(fields.outcome) == "uncertain"
| summarize Events = count()
'''
  }
]

resource alert 'Microsoft.Insights/scheduledQueryRules@2023-12-01' = [for rule in rules: {
  name: 'vellum-${rule.key}'
  location: location
  kind: 'LogAlert'
  properties: {
    displayName: rule.title
    enabled: true
    severity: rule.severity
    scopes: [workspace.id]
    evaluationFrequency: 'PT5M'
    windowSize: 'PT5M'
    autoMitigate: true
    criteria: {
      allOf: [{
        query: rule.query
        timeAggregation: 'Maximum'
        metricMeasureColumn: 'Events'
        operator: 'GreaterThan'
        threshold: 0
        failingPeriods: { numberOfEvaluationPeriods: 1, minFailingPeriodsToAlert: 1 }
      }]
    }
    actions: { actionGroups: [actionGroupId] }
  }
}]
