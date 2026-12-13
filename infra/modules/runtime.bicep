param appName string
@allowed(['api', 'agent', 'worker'])
param role string
param publicIngress bool
param restoreActivationEpoch string
param location string
param tags object
param environmentId string
param image string
param registry string
param registryIdentity string
param runtimeIdentity string
param runtimeClientId string
param dbSecretUri string
param dbSecretVersion string
param postgresHost string
param dbAuth string
param blobUrl string
param queueUrl string
param entraTenant string
param entraAudience string
param entraSpaClientId string
param claimEpoch string
param stableApiRevision string
param apiCanaryPercent int

var isApi = role == 'api'
var isAgent = role == 'agent'
var hasIngress = role != 'worker'
var health = {
  httpGet: { path: '/healthz', port: 8080, scheme: 'HTTP' }
  periodSeconds: 5
  timeoutSeconds: 2
  failureThreshold: 6
}
var apiTraffic = empty(stableApiRevision) ? [{ latestRevision: true, weight: 100 }] : concat(
  apiCanaryPercent < 100 ? [{ revisionName: stableApiRevision, weight: 100 - apiCanaryPercent }] : [],
  apiCanaryPercent > 0 ? [{ latestRevision: true, weight: apiCanaryPercent }] : []
)
var ingress = {
  external: publicIngress
  targetPort: 8080
  allowInsecure: false
  transport: 'auto'
  clientCertificateMode: isAgent ? 'require' : 'ignore'
  traffic: isApi ? apiTraffic : [{ latestRevision: true, weight: 100 }]
}

resource app 'Microsoft.App/containerApps@2025-01-01' = {
  name: appName
  location: location
  tags: union(tags, { dbSecretVersion: dbSecretVersion }, isApi && !empty(restoreActivationEpoch) ? {
    restoreActivationEpoch: restoreActivationEpoch
    restoredDatabaseHost: postgresHost
  } : {})
  identity: {
    type: 'UserAssigned'
    userAssignedIdentities: {
      '${registryIdentity}': {}
      '${runtimeIdentity}': {}
    }
  }
  properties: {
    environmentId: environmentId
    workloadProfileName: 'Consumption'
    configuration: {
      activeRevisionsMode: isApi ? 'Multiple' : 'Single'
      maxInactiveRevisions: 5
      // Null agent or API configuration would otherwise be inherited by an existing worker app.
      ingress: hasIngress ? ingress : null
      registries: [{ server: registry, identity: registryIdentity }]
      identitySettings: [{ identity: registryIdentity, lifecycle: 'None' }]
      secrets: [{ name: 'database-url', keyVaultUrl: dbSecretUri, identity: runtimeIdentity }]
    }
    template: {
      containers: [{
        name: 'vellum'
        image: image
        args: [role]
        resources: { cpu: json('0.5'), memory: '1Gi' }
        env: concat([
          { name: 'VELLUM_MODE', value: 'azure' }
          { name: 'DATABASE_URL', secretRef: 'database-url' }
          { name: 'VELLUM_EXPECTED_DATABASE_HOST', value: postgresHost }
          { name: 'AZURE_CLIENT_ID', value: runtimeClientId }
          { name: 'VELLUM_BLOB_URL', value: blobUrl }
          { name: 'VELLUM_QUEUE_URL', value: queueUrl }
        ], empty(dbAuth) ? [] : [{ name: 'VELLUM_DB_AUTH', value: dbAuth }], hasIngress ? [
          { name: 'VELLUM_LISTEN', value: '0.0.0.0:8080' }
          { name: 'VELLUM_ENTRA_TENANT', value: entraTenant }
          { name: 'VELLUM_ENTRA_AUDIENCE', value: entraAudience }
        ] : [], isAgent ? [{ name: 'VELLUM_CLAIM_EPOCH', value: claimEpoch }] : [],
          isApi ? [{ name: 'VELLUM_STUDIO_DIST', value: '/app/studio' }] : [],
          isApi && !empty(entraSpaClientId) ? [{ name: 'VELLUM_ENTRA_SPA_CLIENT_ID', value: entraSpaClientId }] : [])
        probes: hasIngress ? [
          union(health, { type: 'Startup', periodSeconds: 15, failureThreshold: 10 })
          union(health, { type: 'Readiness' })
          union(health, { type: 'Liveness' })
        ] : []
      }]
      scale: {
        minReplicas: 1
        maxReplicas: role == 'worker' ? 1 : 3
      }
    }
  }
}
