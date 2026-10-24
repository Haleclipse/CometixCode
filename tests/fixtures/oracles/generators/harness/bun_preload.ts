// Bun: `bun [--feature=TREE_SITTER_BASH] --preload ./bun_preload.ts <driver>`.
// Applies the same source patches as the Node hooks (patches.mjs).
import { plugin } from 'bun'
import { patchSource, rebuildRoot } from './patches.mjs'

const root = rebuildRoot().replace(/[.*+?^${}()|[\]\\/]/g, '\\$&')

plugin({
  name: 'cc-2.1.88-oracle-patches',
  setup(build) {
    build.onLoad(
      {
        filter: new RegExp(
          `^${root}/src/(utils/bash/(bashParser|parser|ParsedCommand)\\.ts|bootstrap/state\\.ts)$`,
        ),
      },
      async args => {
        const source = await Bun.file(args.path).text()
        return { contents: patchSource(args.path, source), loader: 'ts' }
      },
    )
  },
})
