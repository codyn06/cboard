#!/usr/bin/env node
/* global process */
// Tracked wrapper exists during npm ci, before TypeScript emits dist/cboard.js.
import { main } from "../dist/cboard.js";
process.exitCode = await main(process.argv.slice(2));
