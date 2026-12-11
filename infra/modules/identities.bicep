param name string
param location string
param tags object
param storageName string
param containerName string
param queueName string
param recoveryEnabled bool

var roles = ['api', 'agent', 'worker', 'migrate', 'pull', 'fence']

resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = [for role in roles: {
  name: '${name}-${role}'
  location: location
  tags: tags
}]
resource recovery 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' = if (recoveryEnabled) {
  name: '${name}-recovery'
  location: location
  tags: tags
}

resource storage 'Microsoft.Storage/storageAccounts@2023-05-01' existing = {
  name: storageName
}
resource blobService 'Microsoft.Storage/storageAccounts/blobServices@2023-05-01' existing = {
  parent: storage
  name: 'default'
}
resource blob 'Microsoft.Storage/storageAccounts/blobServices/containers@2023-05-01' existing = {
  parent: blobService
  name: containerName
}
resource queueService 'Microsoft.Storage/storageAccounts/queueServices@2023-05-01' existing = {
  parent: storage
  name: 'default'
}
resource queue 'Microsoft.Storage/storageAccounts/queueServices/queues@2023-05-01' existing = {
  parent: queueService
  name: queueName
}

var blobContributor = subscriptionResourceId('Microsoft.Authorization/roleDefinitions', 'ba92f5b4-2d11-453d-a403-e96b0029c9fe')
var blobReader = subscriptionResourceId('Microsoft.Authorization/roleDefinitions', '2a2b9908-6ea1-4ae2-8e65-a410df84e7d1')
var queueContributor = subscriptionResourceId('Microsoft.Authorization/roleDefinitions', '974c5e8b-45b9-4653-ba55-5f855dd0fb88')

resource apiBlobAccess 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: blob
  name: guid(blob.id, identity[0].id, blobContributor)
  properties: {
    principalId: identity[0].properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: blobContributor
  }
}
resource agentBlobAccess 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: blob
  name: guid(blob.id, identity[1].id, blobReader)
  properties: {
    principalId: identity[1].properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: blobReader
  }
}
resource workerQueueAccess 'Microsoft.Authorization/roleAssignments@2022-04-01' = {
  scope: queue
  name: guid(queue.id, identity[2].id, queueContributor)
  properties: {
    principalId: identity[2].properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: queueContributor
  }
}
resource recoveryBlobAccess 'Microsoft.Authorization/roleAssignments@2022-04-01' = if (recoveryEnabled) {
  scope: blob
  name: guid(blob.id, recovery!.id, blobReader)
  properties: {
    principalId: recovery!.properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: blobReader
  }
}
output pullId string = identity[4].id
output pullPrincipalId string = identity[4].properties.principalId
