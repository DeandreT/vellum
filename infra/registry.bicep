@minLength(3)
@maxLength(12)
param name string
param location string
param owner string
param instanceId string
param expiresOn string

// Keep release custody outside disposable workload resource groups.
resource registry 'Microsoft.ContainerRegistry/registries@2023-07-01' = {
  name: '${name}${uniqueString(resourceGroup().id)}'
  location: location
  tags: {
    project: 'vellum'
    stage: 'registry'
    owner: owner
    instanceId: instanceId
    expiresOn: expiresOn
  }
  sku: { name: 'Basic' }
  properties: {
    adminUserEnabled: false
    publicNetworkAccess: 'Enabled'
  }
}

output registryName string = registry.name
output registryServer string = registry.properties.loginServer
output registrySubscription string = subscription().subscriptionId
