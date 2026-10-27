// Node module hooks to load CC 2.1.88 source (../rebuild/src) as Bun would.
// Synchronous (module.registerHooks), so they also serve require(): CC loads
// feature-gated modules with `feature('X') ? require('./x.js') : null`, and
// each CC module that calls require gets one from createRequire.
// Env:
//   CC_FEATURES   comma list for bun:bundle feature()
//   CC_PATCH      '' (CC as is, deadline off) | 'dev' (Rust deviations D1, D3,
//                 MAX_TREE_DEPTH, MAX_WALK_DEPTH applied)
//   CC_TREE_DEPTH MAX_TREE_DEPTH for CC_PATCH=dev (default 400)
//   CC_WALK_DEPTH MAX_WALK_DEPTH for CC_PATCH=dev (default 80)
import { readFileSync, existsSync, statSync } from 'node:fs'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { createRequire } from 'node:module'
import { patchSource, rebuildRoot } from './patches.mjs'

const ROOT = rebuildRoot()
const require = createRequire(ROOT + '/package.json')
const ts = require('typescript')

// Node refuses require(esm) inside an import cycle, which Bun's bundle allows.
// Such a require gets the module on first use instead: CC keeps the result
// of a gated require and calls into it later.
const REQUIRE_PRELUDE =
  "import { createRequire as __ccCreateRequire } from 'node:module';\n" +
  'const __ccRequire = __ccCreateRequire(import.meta.url);\n' +
  'const require = id => {\n' +
  '  try {\n' +
  '    return __ccRequire(id)\n' +
  '  } catch (e) {\n' +
  "    if (e?.code !== 'ERR_REQUIRE_CYCLE_MODULE') throw e\n" +
  '    let m\n' +
  '    const get = () => (m ??= __ccRequire(id))\n' +
  '    return new Proxy({}, {\n' +
  '      get: (_, k) => get()[k],\n' +
  '      has: (_, k) => k in get(),\n' +
  '      ownKeys: () => Reflect.ownKeys(get()),\n' +
  '      getOwnPropertyDescriptor: (_, k) => {\n' +
  '        const d = Object.getOwnPropertyDescriptor(get(), k)\n' +
  '        return d && { ...d, configurable: true }\n' +
  '      },\n' +
  '    })\n' +
  '  }\n' +
  '};\n'

function isFile(p) {
  try {
    return statSync(p).isFile()
  } catch {
    return false
  }
}

function candidates(path) {
  const out = []
  if (path.endsWith('.js')) {
    const base = path.slice(0, -3)
    out.push(base + '.ts', base + '.tsx')
  } else if (path.endsWith('.jsx')) {
    out.push(path.slice(0, -4) + '.tsx')
  } else if (!/\.[a-z]+$/i.test(path.split('/').pop())) {
    out.push(path + '.js', path + '.ts', path + '.tsx', path + '/index.js', path + '/index.ts')
  }
  return out
}

export function resolve(specifier, context, next) {
  if (specifier === 'bun:bundle') {
    return { url: 'virtual:bun-bundle', shortCircuit: true }
  }
  if (specifier.startsWith('src/')) {
    specifier = pathToFileURL(ROOT + '/' + specifier).href
  }
  try {
    return next(specifier, context)
  } catch (error) {
    let path = null
    if (specifier.startsWith('file:')) path = fileURLToPath(specifier)
    else if (specifier.startsWith('.') && context.parentURL?.startsWith('file:')) {
      path = fileURLToPath(new URL(specifier, context.parentURL))
    } else if (specifier.startsWith('/')) path = specifier
    if (path) {
      for (const c of candidates(path)) {
        if (isFile(c)) return { url: pathToFileURL(c).href, shortCircuit: true }
      }
    }
    throw error
  }
}

export function load(url, context, next) {
  if (url === 'virtual:bun-bundle') {
    return {
      format: 'module',
      shortCircuit: true,
      source:
        "const F = new Set((process.env.CC_FEATURES || '').split(',').filter(Boolean));\n" +
        'export function feature(name) { return F.has(name) }\n',
    }
  }
  if (!url.startsWith('file:')) return next(url, context)
  const path = fileURLToPath(url)
  if (path.endsWith('.d.ts')) {
    return { format: 'module', shortCircuit: true, source: '' }
  }
  if (path.endsWith('.json') && !path.includes('/node_modules/')) {
    return {
      format: 'module',
      shortCircuit: true,
      source: 'export default ' + readFileSync(path, 'utf8') + ';\n',
    }
  }
  if (path.endsWith('.md') || path.endsWith('.txt')) {
    return {
      format: 'module',
      shortCircuit: true,
      source: 'export default ' + JSON.stringify(readFileSync(path, 'utf8')) + ';\n',
    }
  }
  if ((path.endsWith('.ts') || path.endsWith('.tsx')) && !path.includes('/node_modules/')) {
    let source = readFileSync(path, 'utf8')
    source = patchSource(path, source)
    const out = ts.transpileModule(source, {
      fileName: path,
      compilerOptions: {
        target: ts.ScriptTarget.ES2022,
        module: ts.ModuleKind.ESNext,
        jsx: ts.JsxEmit.ReactJSX,
        jsxImportSource: 'react',
        esModuleInterop: true,
        allowSyntheticDefaultImports: true,
        verbatimModuleSyntax: false,
        isolatedModules: true,
        useDefineForClassFields: true,
      },
    })
    let code = out.outputText
    if (/\brequire\(/.test(code)) {
      code = REQUIRE_PRELUDE + code
    }
    return { format: 'module', shortCircuit: true, source: code }
  }
  return next(url, context)
}
