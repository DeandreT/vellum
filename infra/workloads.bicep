@minLength(3)
@maxLength(12)
param name string
param location string
@allowed(['sandbox', 'staging', 'production'])
param stage string
param owner string
param instanceId string
param expiresOn string
@minLength(71)
@maxLength(71)
param imageDigest string
param registryServer string
param postgresHost string
@minLength(36)
@maxLength(36)
param entraTenant string
@minLength(36)
@maxLength(36)
param entraAudience string
@minLength(36)
@maxLength(36)
param claimEpoch string
@description('Pin each role to an existing Key Vault secret version.')
param dbSecretVersions {
  api: string
  agent: string
  worker: string
  migrate: string
}
@allowed(['migration', 'application'])
param phase string
@description('Optional public client ID for browser sign-in on the human API.')
param entraSpaClientId string = ''
param publicIngress bool = true
param restoreActivationEpoch string = ''
@description('Set to the existing stable API revision during a canary. Empty sends traffic to latest on first deployment only.')
param stableApiRevision string = ''
@minValue(0)
@maxValue(100)
param apiCanaryPercent int = 0

var tags = {
  project: 'vellum'
  stage: stage
  owner: owner
  instanceId: instanceId
  expiresOn: expiresOn
}
var suffix = uniqueString(resourceGroup().id)
var isPasswordSandbox = stage == 'sandbox'
var roles = ['api', 'agent', 'worker', 'migrate']

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: 'kv-${take('${name}-${suffix}', 21)}'
}
resource storage 'Microsoft.Storage/storageAccounts@2023-05-01' existing = {
  name: take('${name}${suffix}', 24)
}
resource environment 'Microsoft.App/managedEnvironments@2025-01-01' existing = {
  name: '${name}-apps'
}
resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = [for role in roles: {
  name: '${name}-${role}'
}]
resource registryIdentity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-pull'
}

var image = '${registryServer}/vellum-service@${imageDigest}'

module apps './modules/runtime.bicep' = [for (role, i) in take(roles, 3): if (phase == 'application') {
  name: '${name}-${role}-app'
  params: {
    appName: '${name}-${role}'
    role: role
    publicIngress: publicIngress
    restoreActivationEpoch: restoreActivationEpoch
    location: location
    tags: tags
    environmentId: environment.id
    image: image
    registry: registryServer
    registryIdentity: registryIdentity.id
    runtimeIdentity: identity[i].id
    runtimeClientId: identity[i].properties.clientId
    dbSecretUri: '${vault.properties.vaultUri}secrets/db-${role}/${dbSecretVersions[role]}'
    dbSecretVersion: dbSecretVersions[role]
    postgresHost: postgresHost
    dbAuth: isPasswordSandbox ? '' : 'managed-identity'
    blobUrl: '${storage.properties.primaryEndpoints.blob}artifacts'
    queueUrl: '${storage.properties.primaryEndpoints.queue}jobs'
    entraTenant: entraTenant
    entraAudience: entraAudience
    entraSpaClientId: role == 'api' ? entraSpaClientId : ''
    claimEpoch: claimEpoch
    stableApiRevision: stableApiRevision
    apiCanaryPercent: apiCanaryPercent
  }
}]

resource migration 'Microsoft.App/jobs@2025-01-01' = if (phase == 'migration') {
  name: '${name}-migrate'
  location: location
  tags: tags
  identity: {
    type: 'UserAssigned'
    userAssignedIdentities: {
      '${registryIdentity.id}': {}
      '${identity[3].id}': {}
    }
  }
  properties: {
    environmentId: environment.id
    workloadProfileName: 'Consumption'
    configuration: {
      triggerType: 'Manual'
      replicaRetryLimit: 0
      replicaTimeout: 600
      manualTriggerConfig: {
        parallelism: 1
        replicaCompletionCount: 1
      }
      registries: [{
        server: registryServer
        identity: registryIdentity.id
      }]
      identitySettings: [{ identity: registryIdentity.id, lifecycle: 'None' }]
      secrets: [{
        name: 'database-url'
        keyVaultUrl: '${vault.properties.vaultUri}secrets/db-migrate/${dbSecretVersions.migrate}'
        identity: identity[3].id
      }]
    }
    template: {
      containers: [{
        name: 'vellum'
        image: image
        args: ['migrate']
        resources: { cpu: json('0.5'), memory: '1Gi' }
        env: concat([
          { name: 'VELLUM_MODE', value: 'azure' }
          { name: 'DATABASE_URL', secretRef: 'database-url' }
          { name: 'VELLUM_EXPECTED_DATABASE_HOST', value: postgresHost }
          { name: 'AZURE_CLIENT_ID', value: identity[3].properties.clientId }
        ], isPasswordSandbox ? [] : [{ name: 'VELLUM_DB_AUTH', value: 'managed-identity' }])
      }]
    }
  }
}
