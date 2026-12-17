#!/usr/bin/env node
/**
 * Agent2API 并行验证脚本：合并官方版本 / 改码后一次跑完前后端验证。
 *
 * 两条链路同时进行，缩短等待：
 *   Rust 链路：scripts/cargo-test.mjs（默认带 --lib，只编译 lib 与 lib(test)，
 *             并在隔离临时目录中运行全部服务端单测；--check 时改为
 *             cargo check --all-targets，只做编译检查不跑单测）
 *   前端链路：i18n 词典构建 → islands 构建（含 tsc）→ 手机端构建（含 tsc）
 *             → vitest → i18n 校验
 *
 * 用法：
 *   node scripts/verify.mjs            # 完整验证（Rust 单测 + 前端链路）
 *   node scripts/verify.mjs --check    # Rust 侧只做编译检查（不跑单测）
 *   node scripts/verify.mjs --rust     # 只跑 Rust 链路
 *   node scripts/verify.mjs --frontend # 只跑前端链路
 *   node scripts/verify.mjs --verbose  # 实时输出各步骤日志（默认只输出起止与失败尾部）
 *
 * 说明：
 *   - Rust 侧默认注入 CARGO_INCREMENTAL=0：合并/大改后增量缓存基本全失效，
 *     关闭可避免写入数十 GB 的 incremental 目录（CI 同样如此设置）。
 *   - 前端链路内各步骤串行，避免同时起多个 tsc / vite 抢占 CPU 与磁盘；
 *     它与 Rust 链路并行。
 */
import { spawn } from 'node:child_process'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const NODE = process.execPath
const argv = process.argv.slice(2)
const has = flag => argv.includes(flag)
const verbose = has('--verbose')
const onlyRust = has('--rust')
const onlyFrontend = has('--frontend')
if (onlyRust && onlyFrontend) {
  console.error('--rust 与 --frontend 不能同时指定')
  process.exit(2)
}
const runRust = onlyRust || !onlyFrontend
const runFrontend = onlyFrontend || !onlyRust
const checkOnly = has('--check')

const cargoEnv = { ...process.env, CARGO_INCREMENTAL: process.env.CARGO_INCREMENTAL ?? '0' }
const npmCmd = process.platform === 'win32' ? 'npm.cmd' : 'npm'

function npmStep(tag, label, args) {
  return {
    tag,
    label,
    cmd: npmCmd,
    args,
    cwd: ROOT,
    env: process.env,
    shell: process.platform === 'win32',
  }
}

const rustStep = checkOnly
  ? {
      tag: 'rust',
      label: 'Rust 编译检查 (cargo check --all-targets)',
      cmd: 'cargo',
      args: [
        'check',
        '--locked',
        '--manifest-path',
        path.join(ROOT, 'desktop-tauri', 'src-tauri', 'Cargo.toml'),
        '--all-targets',
      ],
      cwd: ROOT,
      env: cargoEnv,
    }
  : {
      tag: 'rust',
      label: 'Rust 单测 (cargo test --lib)',
      cmd: NODE,
      args: [path.join(ROOT, 'scripts', 'cargo-test.mjs')],
      cwd: ROOT,
      env: cargoEnv,
    }

const frontendSteps = [
  {
    tag: 'i18n-build',
    label: 'i18n 词典构建',
    cmd: NODE,
    args: [path.join(ROOT, 'desktop-tauri', 'i18n', 'build.mjs')],
    cwd: ROOT,
    env: process.env,
  },
  npmStep('islands-build', '前端 islands 构建 (tsc + vite)', ['--prefix', 'desktop-tauri/ui-islands', 'run', 'build']),
  npmStep('mobile-build', '手机端产物构建 (tsc + vite)', ['--prefix', 'desktop-tauri/mobile', 'run', 'build']),
  // 并行跑 Rust 编译时机器负载较高，个别真实渲染用例（island-lazy 设置页）接近 5s 默认上限，放宽超时避免误报
  npmStep('vitest', '前端单测 (vitest)', ['--prefix', 'desktop-tauri/ui-islands', 'test', '--', '--testTimeout=15000']),
  {
    tag: 'i18n-check',
    label: '多语言校验 (check.mjs)',
    cmd: NODE,
    args: [path.join(ROOT, 'desktop-tauri', 'i18n', 'check.mjs')],
    cwd: ROOT,
    env: process.env,
  },
]

function formatDuration(ms) {
  if (ms < 1000) return `${ms}ms`
  const seconds = Math.round(ms / 1000)
  if (seconds < 60) return `${seconds}s`
  return `${Math.floor(seconds / 60)}m${String(seconds % 60).padStart(2, '0')}s`
}

const TAIL_LIMIT = 100

function runStep(step) {
  return new Promise(resolve => {
    const started = Date.now()
    console.log(`[${step.tag}] ▶ ${step.label}`)
    let child
    try {
      child = spawn(step.cmd, step.args, {
        cwd: step.cwd,
        env: step.env,
        shell: Boolean(step.shell),
        stdio: ['ignore', 'pipe', 'pipe'],
      })
    } catch (error) {
      resolve({ ...step, ok: false, durationMs: Date.now() - started, tail: [`无法启动：${error.message}`] })
      return
    }
    const tail = []
    const collect = chunk => {
      for (const line of chunk.toString().split(/\r?\n/)) {
        if (!line) continue
        tail.push(line)
        if (tail.length > TAIL_LIMIT) tail.shift()
        if (verbose) console.log(`[${step.tag}] ${line}`)
      }
    }
    child.stdout.on('data', collect)
    child.stderr.on('data', collect)
    let settled = false
    const finish = (ok, detail) => {
      if (settled) return
      settled = true
      const durationMs = Date.now() - started
      console.log(`[${step.tag}] ${ok ? '✔' : '✘'} ${step.label} — ${formatDuration(durationMs)}`)
      if (!ok && tail.length) {
        console.log(`[${step.tag}] --- 失败输出（末尾 ${tail.length} 行）---`)
        for (const line of tail) console.log(`[${step.tag}] ${line}`)
      }
      resolve({ ...step, ok, durationMs, tail, detail })
    }
    child.once('error', error => finish(false, error.message))
    child.once('close', (code, signal) => finish(code === 0, signal ? `signal=${signal}` : `exit=${code}`))
  })
}

async function runTrack(steps) {
  const results = []
  for (const step of steps) {
    // 前一步失败后继续跑后续步骤：一次暴露全部问题，而不是修一个跑一次
    results.push(await runStep(step))
  }
  return results
}

const started = Date.now()
const tracks = []
if (runRust) tracks.push(runTrack([rustStep]))
if (runFrontend) tracks.push(runTrack(frontendSteps))
const results = (await Promise.all(tracks)).flat()
const totalMs = Date.now() - started

console.log('\n验证汇总：')
for (const result of results) {
  console.log(`  ${result.ok ? '✔' : '✘'} ${result.label} — ${formatDuration(result.durationMs)}${result.ok ? '' : ` (${result.detail})`}`)
}
const failed = results.filter(result => !result.ok)
console.log(`总耗时 ${formatDuration(totalMs)}，${results.length - failed.length}/${results.length} 项通过`)
if (failed.length) process.exitCode = 1
