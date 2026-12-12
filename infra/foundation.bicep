targetScope = 'resourceGroup'

@description('Short lowercase deployment name, unique within its resource group.')
@minLength(3)
@maxLength(12)
param name string

@description('The single region approved for this deployment.')
param location string
@allowed(['sandbox', 'staging', 'production'])
param stage string
param owner string
@description('Unique custody identifier for this deployment. Keep it fixed over updates.')
param instanceId string
@description('ISO 8601 UTC expiry. For persistent environments use their next approved review date.')
param expiresOn string

@description('Monthly budget ceiling for alerting, in subscription billing currency.')
@minValue(1)
param monthlyBudget int
param budgetStart string
param budgetEnd string
@minLength(1)
param budgetEmails array

@description('Approved shared ACR in the same Entra tenant and region; lives beyond sandbox teardown.')
param registryName string
param registryResourceGroup string
param registrySubscription string = subscription().subscriptionId

@description('Database server administrator. Used only from an approved private admin path.')
param postgresAdmin string = ''
@secure()
param postgresAdminPassword string = ''
@description('Entra group object ID for PostgreSQL administration; empty only for a disposable password-auth sandbox.')
param postgresEntraAdminObjectId string = ''
param postgresEntraAdminName string = ''
@allowed(['new', 'network-only', 'recovered'])
param postgresMode string = 'new'
@description('Isolated point-in-time restore already provisioned in the foundation network.')
param recoveredPostgresName string = ''

var tags = {
  project: 'vellum'
  stage: stage
  owner: owner
  instanceId: instanceId
  expiresOn: expiresOn
}
var suffix = uniqueString(resourceGroup().id)
var objectName = '${name}-${suffix}'

module network './modules/network.bicep' = {
  name: '${name}-network'
  params: {
    name: name
    location: location
    tags: tags
  }
}

resource registry 'Microsoft.ContainerRegistry/registries@2023-07-01' existing = {
  name: registryName
  scope: resourceGroup(registrySubscription, registryResourceGroup)
}

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' = {
  name: 'kv-${take(objectName, 21)}'
  location: location
  tags: tags
  properties: {
    tenantId: tenant().tenantId
    sku: {
      family: 'A'
      name: 'standard'
    }
    enableRbacAuthorization: true
    enablePurgeProtection: stage != 'sandbox'
    softDeleteRetentionInDays: stage == 'sandbox' ? 7 : 90
    publicNetworkAccess: 'Disabled'
    networkAcls: {
      bypass: 'None'
      defaultAction: 'Deny'
    }
  }
}

resource storage 'Microsoft.Storage/storageAccounts@2023-05-01' = {
  name: take('${name}${suffix}', 24)
  location: location
  tags: tags
  sku: {
    name: 'Standard_LRS'
  }
  kind: 'StorageV2'
  properties: {
    allowBlobPublicAccess: false
    allowSharedKeyAccess: false
    minimumTlsVersion: 'TLS1_2'
    supportsHttpsTrafficOnly: true
    publicNetworkAccess: 'Disabled'
    networkAcls: {
      bypass: 'None'
      defaultAction: 'Deny'
    }
  }
}

resource blobService 'Microsoft.Storage/storageAccounts/blobServices@2023-05-01' = {
  parent: storage
  name: 'default'
  properties: {
    isVersioningEnabled: true
    deleteRetentionPolicy: {
      enabled: true
      days: 14
    }
    containerDeleteRetentionPolicy: {
      enabled: true
      days: 14
    }
  }
}

resource blob 'Microsoft.Storage/storageAccounts/blobServices/containers@2023-05-01' = {
  parent: blobService
  name: 'artifacts'
  properties: {
    publicAccess: 'None'
  }
}

resource queueService 'Microsoft.Storage/storageAccounts/queueServices@2023-05-01' = {
  parent: storage
  name: 'default'
}

resource queue 'Microsoft.Storage/storageAccounts/queueServices/queues@2023-05-01' = {
  parent: queueService
  name: 'jobs'
}

var privateLinks = [
  { group: 'blob', target: storage.id, zone: 'privatelink.blob.${environment().suffixes.storage}' }
  { group: 'queue', target: storage.id, zone: 'privatelink.queue.${environment().suffixes.storage}' }
  { group: 'vault', target: vault.id, zone: 'privatelink${environment().suffixes.keyvaultDns}' }
]

module privateEndpoints './modules/private-endpoint.bicep' = [for link in privateLinks: {
  name: '${name}-${link.group}-endpoint'
  params: {
    name: '${name}-${link.group}'
    location: location
    tags: tags
    group: link.group
    target: link.target
    dnsZone: link.zone
    virtualNetworkId: network.outputs.virtualNetworkId
    subnetId: network.outputs.endpointSubnetId
  }
}]

resource postgres 'Microsoft.DBforPostgreSQL/flexibleServers@2024-08-01' = if (postgresMode == 'new') {
  name: objectName
  location: location
  tags: tags
  sku: {
    name: stage == 'sandbox' ? 'Standard_B1ms' : 'Standard_D2ds_v5'
    tier: stage == 'sandbox' ? 'Burstable' : 'GeneralPurpose'
  }
  properties: union({
    version: '16'
    authConfig: {
      activeDirectoryAuth: empty(postgresEntraAdminObjectId) ? 'Disabled' : 'Enabled'
      passwordAuth: stage == 'sandbox' ? 'Enabled' : 'Disabled'
    }
    backup: {
      backupRetentionDays: stage == 'sandbox' ? 7 : 14
      geoRedundantBackup: 'Disabled'
    }
    storage: {
      storageSizeGB: 32
      autoGrow: 'Disabled'
    }
    network: {
      delegatedSubnetResourceId: network.outputs.postgresSubnetId
      privateDnsZoneArmResourceId: network.outputs.postgresDnsZoneId
      publicNetworkAccess: 'Disabled'
    }
  }, stage == 'sandbox' ? {
    administratorLogin: postgresAdmin
    administratorLoginPassword: postgresAdminPassword
  } : {})
}

resource entraAdmin 'Microsoft.DBforPostgreSQL/flexibleServers/administrators@2024-08-01' = if (postgresMode == 'new' && !empty(postgresEntraAdminObjectId)) {
  parent: postgres
  name: postgresEntraAdminObjectId
  properties: {
    principalName: postgresEntraAdminName
    principalType: 'Group'
    tenantId: tenant().tenantId
  }
}

resource requireTls 'Microsoft.DBforPostgreSQL/flexibleServers/configurations@2024-08-01' = if (postgresMode == 'new') {
  parent: postgres
  name: 'require_secure_transport'
  properties: {
    value: 'on'
    source: 'user-override'
  }
}

resource database 'Microsoft.DBforPostgreSQL/flexibleServers/databases@2024-08-01' = if (postgresMode == 'new') {
  parent: postgres
  name: 'vellum'
  properties: {
    charset: 'UTF8'
    collation: 'en_US.utf8'
  }
}

resource recoveredPostgres 'Microsoft.DBforPostgreSQL/flexibleServers@2024-08-01' existing = if (postgresMode == 'recovered') {
  name: recoveredPostgresName
}

resource logs 'Microsoft.OperationalInsights/workspaces@2023-09-01' = {
  name: '${name}-logs'
  location: location
  tags: tags
  properties: {
    sku: {
      name: 'PerGB2018'
    }
    retentionInDays: 30
    workspaceCapping: {
      dailyQuotaGb: stage == 'sandbox' ? json('0.1') : 1
    }
    features: {
      disableLocalAuth: true
    }
  }
}

resource appsEnvironment 'Microsoft.App/managedEnvironments@2025-01-01' = {
  name: '${name}-apps'
  location: location
  tags: tags
  properties: {
    zoneRedundant: false
    workloadProfiles: [
      {
        name: 'Consumption'
        workloadProfileType: 'Consumption'
      }
    ]
    vnetConfiguration: {
      internal: false
      infrastructureSubnetId: network.outputs.appsSubnetId
    }
    appLogsConfiguration: {
      destination: 'azure-monitor'
    }
  }
}

resource diagnostics 'Microsoft.Insights/diagnosticSettings@2021-05-01-preview' = {
  scope: appsEnvironment
  name: 'vellum-logs'
  properties: {
    workspaceId: logs.id
    logAnalyticsDestinationType: 'Dedicated'
    logs: [
      { category: 'ContainerAppConsoleLogs', enabled: true }
      { category: 'ContainerAppSystemLogs', enabled: true }
    ]
  }
}

resource budget 'Microsoft.Consumption/budgets@2023-11-01' = {
  name: '${name}-monthly'
  properties: {
    category: 'Cost'
    amount: monthlyBudget
    timeGrain: 'Monthly'
    timePeriod: {
      startDate: budgetStart
      endDate: budgetEnd
    }
    notifications: {
      actual80: {
        enabled: true
        operator: 'GreaterThanOrEqualTo'
        threshold: 80
        thresholdType: 'Actual'
        contactEmails: budgetEmails
      }
      forecast100: {
        enabled: true
        operator: 'GreaterThanOrEqualTo'
        threshold: 100
        thresholdType: 'Forecasted'
        contactEmails: budgetEmails
      }
    }
  }
}

module identities './modules/identities.bicep' = {
  name: '${name}-identities'
  params: {
    name: name
    location: location
    tags: tags
    storageName: storage.name
    containerName: blob.name
    queueName: queue.name
    recoveryEnabled: postgresMode != 'new'
  }
}

module acrPull './modules/acr-pull.bicep' = {
  name: 'pull-${name}-${suffix}'
  scope: resourceGroup(registrySubscription, registryResourceGroup)
  params: {
    name: registryName
    pullId: identities.outputs.pullId
    pullPrincipalId: identities.outputs.pullPrincipalId
  }
}

output registryName string = registryName
output registryServer string = registry.properties.loginServer
output registrySubscription string = registrySubscription
output vaultUri string = vault.properties.vaultUri
output postgresHost string = postgresMode == 'new'
  ? postgres!.properties.fullyQualifiedDomainName
  : (postgresMode == 'recovered' ? recoveredPostgres!.properties.fullyQualifiedDomainName : '')
output postgresMode string = postgresMode
output postgresSubnet string = network.outputs.postgresSubnetId
output postgresDnsZone string = network.outputs.postgresDnsZoneId
output pullAssignmentId string = acrPull.outputs.assignmentId
output blobUrl string = '${storage.properties.primaryEndpoints.blob}${blob.name}'
output queueUrl string = '${storage.properties.primaryEndpoints.queue}${queue.name}'
output environmentName string = appsEnvironment.name
