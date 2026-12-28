import { fileURLToPath } from 'node:url'
import { checkProject } from '../../../scripts/shared/typecheck.mjs'

checkProject(fileURLToPath(new URL('../tsconfig.json', import.meta.url)), { emit: true })
