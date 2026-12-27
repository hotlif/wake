import * as vscode from 'vscode'

export async function run(): Promise<void> {
  let phase = 'startup'
  try {
    await runSuite(value => { phase = value })
  } catch (error) {
    const detail = error instanceof Error ? error.stack ?? error.message : String(error)
    const message = `${phase}: ${detail}`
    console.error(`::error title=Crab CSS Extension Host::${escapeWorkflowCommand(message)}`)
    throw error
  }
}

async function runSuite(setPhase: (value: string) => void): Promise<void> {
  setPhase('extension activation')
  const extension = vscode.extensions.getExtension('crab-dev.crab-css')
  if (!extension) throw new Error('Crab CSS extension is not registered')
  await extension.activate()

  setPhase('automatic completion document setup')
  const automaticDocument = await vscode.workspace.openTextDocument({
    language: 'typescript',
    content: "import { css } from '@crab-dev/css'\nconst automatic = css``\nconst ordinary = ''\n",
  })
  const automaticEditor = await vscode.window.showTextDocument(automaticDocument)
  const automaticPosition = automaticDocument.positionAt(
    automaticDocument.getText().indexOf('``') + 1,
  )
  setPhase('automatic completion provider readiness')
  await waitFor(async () => {
    const completions = await vscode.commands.executeCommand<vscode.CompletionList>(
      'vscode.executeCompletionItemProvider',
      automaticDocument.uri,
      automaticPosition,
    )
    return completions?.items.some(item => item.label === 'display') ?? false
  }, 'CSS completion provider was not ready for the automatic-suggestion document')
  setPhase('automatic property typing')
  await vscode.commands.executeCommand('workbench.action.focusActiveEditorGroup')
  automaticEditor.selection = new vscode.Selection(automaticPosition, automaticPosition)
  for (const character of 'disp') {
    await vscode.commands.executeCommand('type', { text: character })
    await new Promise(resolve => setTimeout(resolve, 20))
  }
  setPhase('automatic property suggestion acceptance')
  await waitFor(async () => {
    await vscode.commands.executeCommand('acceptSelectedSuggestion')
    return automaticDocument.getText().includes('css`display: `')
  }, 'typing a CSS property prefix did not open and accept the display completion')
  setPhase('automatic value suggestion acceptance')
  await waitFor(async () => {
    await vscode.commands.executeCommand('acceptSelectedSuggestion')
    return automaticDocument.getText().includes('css`display: block`')
  }, 'accepting a CSS property did not open and accept its top-ranked value completion')

  setPhase('ordinary TypeScript string isolation')
  const ordinaryPosition = automaticDocument.positionAt(
    automaticDocument.getText().indexOf("''") + 1,
  )
  automaticEditor.selection = new vscode.Selection(ordinaryPosition, ordinaryPosition)
  for (const character of 'disp') {
    await vscode.commands.executeCommand('type', { text: character })
    await new Promise(resolve => setTimeout(resolve, 20))
  }
  await new Promise(resolve => setTimeout(resolve, 300))
  await vscode.commands.executeCommand('acceptSelectedSuggestion')
  if (!automaticDocument.getText().includes("ordinary = 'disp'")) {
    throw new Error('CSS completion changed an ordinary TypeScript string')
  }

  setPhase('fixture completion provider')
  const uri = vscode.Uri.joinPath(vscode.workspace.workspaceFolders![0].uri, 'component.ts')
  const document = await vscode.workspace.openTextDocument(uri)
  await vscode.window.showTextDocument(document)
  await waitFor(async () => {
    const position = document.positionAt(document.getText().indexOf('disp') + 4)
    const completions = await vscode.commands.executeCommand<vscode.CompletionList>(
      'vscode.executeCompletionItemProvider',
      uri,
      position,
    )
    return completions?.items.some(item => item.label === 'display') ?? false
  }, 'CSS completion was not returned')

  setPhase('fixture formatting')
  const edits = await vscode.commands.executeCommand<vscode.TextEdit[]>(
    'vscode.executeFormatDocumentProvider',
    uri,
    { tabSize: 2, insertSpaces: true },
  )
  if (!edits?.length) throw new Error('Crab CSS formatter returned no edits')

  setPhase('fixture diagnostics')
  await document.save()
  await waitFor(
    async () => vscode.languages.getDiagnostics(uri).some(diagnostic => diagnostic.source === 'crab-css'),
    'Crab CSS diagnostics were not published',
  )

  setPhase('TSX color ranges')
  const palette = await vscode.workspace.openTextDocument({
    language: 'typescriptreact',
    content: [
      "import { createVar as variable, globalStyle } from '@crab-dev/css'",
      "const accent = variable('#1234')",
      'globalStyle`#abc { color: #abcdef; background: ${accent}; }`',
      'const element = <div />',
    ].join('\n'),
  })
  await vscode.window.showTextDocument(palette)
  await waitFor(async () => {
    const colors = await vscode.commands.executeCommand<vscode.ColorInformation[]>(
      'vscode.executeDocumentColorProvider', palette.uri,
    )
    const literals = colors?.map(color => palette.getText(color.range)) ?? []
    return literals.includes('#1234') && literals.includes('#abcdef') && !literals.includes('#abc')
  }, 'TSX color ranges must exclude selectors and string quotes')

  setPhase('TSX contextual completion and signature help')
  const sample = await vscode.workspace.openTextDocument({
    language: 'typescriptreact',
    content: "import { css } from '@crab-dev/css'\nconst a = css`width: 10p; color: re; height: clamp(1px, 5vw, 8px); &:ho {}`",
  })
  await vscode.window.showTextDocument(sample)
  const after = (prefix: string) => sample.positionAt(sample.getText().indexOf(prefix) + prefix.length)
  for (const [prefix, label] of [['10p', '10px'], ['color: re', 'red'], ['&:ho', ':hover']] as const) {
    await waitFor(async () => {
      const list = await vscode.commands.executeCommand<vscode.CompletionList>(
        'vscode.executeCompletionItemProvider', sample.uri, after(prefix),
      )
      return list?.items.some(item => item.label === label) ?? false
    }, `Missing ${label} after ${prefix}`)
  }
  await waitFor(async () => {
    const help = await vscode.commands.executeCommand<vscode.SignatureHelp>(
      'vscode.executeSignatureHelpProvider', sample.uri, after('1px, '),
    )
    return help?.activeParameter === 1
  }, 'Expected the second clamp parameter')

  setPhase('language server restart')
  await vscode.commands.executeCommand('crabCss.restartLanguageServer')
}

function escapeWorkflowCommand(value: string): string {
  return value.replaceAll('%', '%25').replaceAll('\r', '%0D').replaceAll('\n', '%0A')
}

async function waitFor(check: () => Promise<boolean>, message: string): Promise<void> {
  const deadline = Date.now() + 10_000
  while (Date.now() < deadline) {
    if (await check()) return
    await new Promise(resolve => setTimeout(resolve, 100))
  }
  throw new Error(message)
}
