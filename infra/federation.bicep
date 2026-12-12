@description('Existing user-assigned deployment identity in the approved security resource group.')
param identityName string
@description('GitHub owner/repo, exactly as in the GitHub OIDC subject.')
param repository string
@description('Protected GitHub Actions environment, without a colon.')
param githubEnvironment string

resource identity 'Microsoft.ManagedIdentity/userAssignedIdentities@2023-01-31' existing = {
  name: identityName
}

resource federation 'Microsoft.ManagedIdentity/userAssignedIdentities/federatedIdentityCredentials@2023-01-31' = {
  parent: identity
  name: githubEnvironment
  properties: {
    issuer: 'https://token.actions.githubusercontent.com'
    audiences: ['api://AzureADTokenExchange']
    subject: 'repo:${repository}:environment:${githubEnvironment}'
  }
}
