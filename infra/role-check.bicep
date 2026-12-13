// Private operator provisioning only. No role assignments or new principals.
param name string
param location string
param tags object
@allowed(['api', 'agent', 'worker'])
param role string
param registryServer string
param imageDigest string
param dbSecretVersion string
param postgresHost string

resource environment 'Microsoft.App/managedEnvironments@2025-01-01' existing = {
  name: '${name}-apps'
}
resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-${role}'
}
resource pull 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-pull'
}
resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: 'kv-${take('${name}-${uniqueString(resourceGroup().id)}', 21)}'
}

resource check 'Microsoft.App/jobs@2025-01-01' = {
  name: '${name}-check-${role}'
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
      secrets: [{
        name: 'database-url'
        keyVaultUrl: '${vault.properties.vaultUri}secrets/db-${role}/${dbSecretVersion}'
        identity: identity.id
      }]
    }
    template: {
      containers: [{
        name: 'vellum'
        image: '${registryServer}/vellum-service@${imageDigest}'
        args: ['check-compatibility']
        resources: { cpu: json('0.5'), memory: '1Gi' }
        env: concat([
          { name: 'VELLUM_MODE', value: 'azure' }
          { name: 'DATABASE_URL', secretRef: 'database-url' }
          { name: 'VELLUM_EXPECTED_DATABASE_HOST', value: postgresHost }
          { name: 'AZURE_CLIENT_ID', value: identity.properties.clientId }
        ], tags.stage == 'sandbox' ? [] : [{ name: 'VELLUM_DB_AUTH', value: 'managed-identity' }])
      }]
    }
  }
}
