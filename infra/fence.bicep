@minLength(3)
@maxLength(12)
param name string
param location string
param tags object
param registryServer string
@minLength(71)
@maxLength(71)
param imageDigest string
param postgresHost string
param postgresUser string
param sandboxSecretVersion string = ''
param expectedEpoch string
param claimEpoch string
param restoreActivationEpoch string = ''

resource environment 'Microsoft.App/managedEnvironments@2025-01-01' existing = {
  name: '${name}-apps'
}
resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-fence'
}
resource pull 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-pull'
}
resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: 'kv-${take('${name}-${uniqueString(resourceGroup().id)}', 21)}'
}

var sandboxPassword = !empty(sandboxSecretVersion)
resource fence 'Microsoft.App/jobs@2025-01-01' = {
  name: '${name}-fence'
  location: location
  tags: tags
  identity: {
    type: 'UserAssigned'
    userAssignedIdentities: {
      '${pull.id}': {}
      '${identity.id}': {}
    }
  }
  properties: {
    environmentId: environment.id
    workloadProfileName: 'Consumption'
    configuration: {
      triggerType: 'Manual'
      replicaRetryLimit: 0
      replicaTimeout: 120
      manualTriggerConfig: { parallelism: 1, replicaCompletionCount: 1 }
      registries: [{ server: registryServer, identity: pull.id }]
      identitySettings: [{ identity: pull.id, lifecycle: 'None' }]
      secrets: sandboxPassword ? [{
        name: 'fence-password'
        keyVaultUrl: '${vault.properties.vaultUri}secrets/print-fence-password/${sandboxSecretVersion}'
        identity: identity.id
      }] : []
    }
    template: {
      containers: [{
        name: 'fence'
        image: '${registryServer}/vellum-operations@${imageDigest}'
        args: ['status']
        resources: { cpu: json('0.25'), memory: '0.5Gi' }
        env: concat([
          { name: 'AZURE_CLIENT_ID', value: identity.properties.clientId }
          { name: 'PGHOST', value: postgresHost }
          { name: 'PGUSER', value: postgresUser }
          { name: 'DB_AUTH', value: sandboxPassword ? 'sandbox-password' : 'managed-identity' }
          { name: 'EXPECTED_EPOCH', value: expectedEpoch }
          { name: 'CLAIM_EPOCH', value: claimEpoch }
          { name: 'VELLUM_RESTORE_ACTIVATION_EPOCH', value: restoreActivationEpoch }
        ], sandboxPassword ? [{ name: 'PGPASSWORD', secretRef: 'fence-password' }] : [])
      }]
    }
  }
}
