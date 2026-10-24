// Node: `node --import ./register.mjs --experimental-transform-types <driver>`.
import { register } from 'node:module'

register('./hooks.mjs', import.meta.url)
