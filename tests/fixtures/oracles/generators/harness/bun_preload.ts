// Bun: `bun [--feature=TREE_SITTER_BASH] --preload ./bun_preload.ts <driver>`.
// Applies the same source patches as the Node hooks (patches.mjs). The load
// callback is synchronous: Bun refuses require() of a module an async
// callback loaded, and CC requires feature-gated modules.
import { plugin } from 'bun'
import { readFileSync } from 'node:fs'
import { patchSource, rebuildRoot } from './patches.mjs'

const root = rebuildRoot().replace(/[.*+?^${}()|[\]\\/]/g, '\\$&')

plugin({
  name: 'cc-2.1.88-oracle-patches',
  setup(build) {
    build.onLoad(
      {
        filter: new RegExp(
          `^${root}/src/(utils/bash/(bashParser|parser|ParsedCommand)\\.ts|utils/powershell/parser\\.ts|utils/permissions/yoloClassifier\\.ts|utils/protectedNamespace\\.ts|bootstrap/state\\.ts|utils/hooks\\.ts)$`,
        ),
      },
      args => ({
        contents: patchSource(args.path, readFileSync(args.path, 'utf8')),
        loader: 'ts',
      }),
    )
  },
})
