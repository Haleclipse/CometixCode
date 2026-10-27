// Node: `node --import ./register.mjs --experimental-transform-types <driver>`.
import { registerHooks } from 'node:module'
import { load, resolve } from './hooks.mjs'

registerHooks({ resolve, load })
