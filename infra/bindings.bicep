// Apply after the private database operator has created the four Key Vault secret names.
param name string
@description('Whether the disposable database fence uses a separate Key Vault password.')
param sandboxFencePassword bool = false
param recoveryEnabled bool = false

var roles = recoveryEnabled ? ['api', 'agent', 'worker', 'migrate', 'recovery'] : ['api', 'agent', 'worker', 'migrate']
var kvSecretsUser = subscriptionResourceId('Microsoft.Authorization/roleDefinitions', '4633458b-17de-408a-b874-0445c86b69e6')

resource vault 'Microsoft.KeyVault/vaults@2023-07-01' existing = {
  name: 'kv-${take('${name}-${uniqueString(resourceGroup().id)}', 21)}'
}
resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = [for role in roles: {
  name: '${name}-${role}'
}]
resource dbSecret 'Microsoft.KeyVault/vaults/secrets@2023-07-01' existing = [for role in roles: {
  parent: vault
  name: 'db-${role}'
}]

resource secretRead 'Microsoft.Authorization/roleAssignments@2022-04-01' = [for (role, i) in roles: {
  scope: dbSecret[i]
  name: guid(dbSecret[i].id, identity[i].id, kvSecretsUser)
  properties: {
    principalId: identity[i].properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: kvSecretsUser
  }
}]

resource fence 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: '${name}-fence'
}
resource fencePassword 'Microsoft.KeyVault/vaults/secrets@2023-07-01' existing = {
  parent: vault
  name: 'print-fence-password'
}
resource fenceRead 'Microsoft.Authorization/roleAssignments@2022-04-01' = if (sandboxFencePassword) {
  scope: fencePassword
  name: guid(fencePassword.id, fence.id, kvSecretsUser)
  properties: {
    principalId: fence.properties.principalId
    principalType: 'ServicePrincipal'
    roleDefinitionId: kvSecretsUser
  }
}
