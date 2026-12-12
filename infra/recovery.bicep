param name string
param location string
param tags object
param image string
param registryServer string
param dbSecretVersion string
param dbAuth string
param postgresHost string
param blobUrl string
param queueUrl string

resource environment 'Microsoft.App/managedEnvironments@2025-01-01' existing = {
  name: '${name}-apps'
}
resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-recovery'
}
resource pull 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-pull'
}
resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: 'kv-${take('${name}-${uniqueString(resourceGroup().id)}', 21)}'
}

resource recovery 'Microsoft.App/jobs@2025-01-01' = {
  name: '${name}-recovery'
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
        keyVaultUrl: '${vault.properties.vaultUri}secrets/db-recovery/${dbSecretVersion}'
        identity: identity.id
      }]
    }
    template: {
      containers: [{
        name: 'recovery'
        image: image
        // No job, epoch or evidence is retained in the default template.
        args: ['recover-job']
        resources: { cpu: json('0.25'), memory: '0.5Gi' }
        env: concat([
          { name: 'VELLUM_MODE', value: 'azure' }
          { name: 'DATABASE_URL', secretRef: 'database-url' }
          { name: 'VELLUM_EXPECTED_DATABASE_HOST', value: postgresHost }
          { name: 'AZURE_CLIENT_ID', value: identity.properties.clientId }
          { name: 'VELLUM_BLOB_URL', value: blobUrl }
          { name: 'VELLUM_QUEUE_URL', value: queueUrl }
        ], empty(dbAuth) ? [] : [{ name: 'VELLUM_DB_AUTH', value: dbAuth }])
      }]
    }
  }
}
