// Read-only. LanguageService resolves types and imports without loading plugins or running the project.
const ts = require(process.argv[1])
const file = process.argv[2]
const dir = require('node:path').dirname(file)
const config = ts.findConfigFile(dir, ts.sys.fileExists) || ts.findConfigFile(dir, ts.sys.fileExists, 'jsconfig.json')
const options = {
  target: ts.ScriptTarget.ESNext,
  module: ts.ModuleKind.ESNext,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  jsx: ts.JsxEmit.Preserve,
  allowJs: true, checkJs: true, skipLibCheck: true
}
if (config) {
  const json = ts.readConfigFile(config, ts.sys.readFile).config
  if (json) {
    // Only the open file and its dependencies, without enumerating the entire project.
    const host = { ...ts.sys, readDirectory: () => [] }
    Object.assign(options, ts.parseJsonConfigFileContent(json, host, require('node:path').dirname(config)).options)
  }
}
let version = 0, snapshot
const service = ts.createLanguageService({
  ...ts.sys,
  useCaseSensitiveFileNames: () => ts.sys.useCaseSensitiveFileNames,
  getCompilationSettings: () => options,
  getScriptFileNames: () => [file],
  getScriptVersion: name => name === file ? String(version) : String(ts.sys.getModifiedTime(name)?.getTime()),
  getScriptSnapshot(name) {
    if (name === file) return snapshot
    const text = ts.sys.readFile(name)
    return text == null ? undefined : ts.ScriptSnapshot.fromString(text)
  },
  getCurrentDirectory: () => dir,
  getDefaultLibFileName: ts.getDefaultLibFilePath
})
require('node:readline').createInterface({ input: process.stdin }).on('line', line => {
  const [text, cursor] = JSON.parse(line)
  version++
  snapshot = ts.ScriptSnapshot.fromString(text)
  const src = service.getProgram().getSourceFile(file)
  const errors = service.getSyntacticDiagnostics(file)
  if (!errors.length) errors.push(...service.getSemanticDiagnostics(file))
  const problems = errors.filter(e => e.category === ts.DiagnosticCategory.Error).slice(0, 64).map(e => {
    const { line } = src.getLineAndCharacterOfPosition(e.start)
    const start = src.getLineStarts()[line]
    const col = Buffer.byteLength(text.slice(start, e.start))
    const end = col + Buffer.byteLength(text.slice(e.start, e.start + e.length))
    const message = ts.flattenDiagnosticMessageText(e.messageText, ' ').slice(0, 400)
    return { line, col, end, message }
  })
  let completions
  if (cursor) {
    const start = src.getLineStarts()[cursor[0]]
    // Midterm columns are UTF-8 bytes; the service works in UTF-16 code units.
    const pos = start + Buffer.from(text.slice(start, start + cursor[1])).subarray(0, cursor[1]).toString().length
    const typed = text.slice(start, pos).match(/[\p{L}\p{N}_$]*$/u)[0]
    const prefix = typed.toLowerCase()
    const info = service.getCompletionsAtPosition(file, pos, { includeCompletionsForModuleExports: false })
    completions = info?.entries.filter(e => !e.hasAction && e.name.toLowerCase().startsWith(prefix)
      && /^[\p{L}\p{N}_$]{1,96}$/u.test(e.name))
      .sort((a, b) => Number(b.name.startsWith(typed)) - Number(a.name.startsWith(typed)) ||
        a.sortText.localeCompare(b.sortText) || a.name.length - b.name.length).slice(0, 100).map(e => [e.name, e.kind])
  }
  process.stdout.write(JSON.stringify({ problems, completions }) + '\n')
})
