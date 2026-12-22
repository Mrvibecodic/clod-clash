// Только YAML и JavaScript: `monaco-editor` целиком тянет ещё восемьдесят языков.
import 'monaco-editor/esm/vs/basic-languages/javascript/javascript.contribution.js'
import 'monaco-editor/esm/vs/basic-languages/yaml/yaml.contribution.js'

export * from 'monaco-editor/esm/vs/editor/edcore.main.js'
export { createWebWorker } from 'monaco-editor/esm/vs/common/workers.js'
export * as typescript from 'monaco-editor/esm/vs/language/typescript/monaco.contribution.js'
