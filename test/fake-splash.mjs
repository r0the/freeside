#!/usr/bin/env node
// Test double for `splash serve`: accepts the same base arguments and
// behaves like a minimal Splash server for router tests.

import http from 'node:http';
import fs from 'node:fs';
import process from 'node:process';

const argv = process.argv.slice(2);

function argValue(flag) {
  const i = argv.indexOf(flag);
  return i >= 0 ? argv[i + 1] : null;
}

const model = argValue('--model');
const port = Number(argValue('--port'));
const aliases = [];
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === '--served-model-name') aliases.push(argv[i + 1]);
}
const startDelayMs = Number(argValue('--fake-start-delay-ms') ?? 50);
const downloadDelayMs = Number(argValue('--fake-download-delay-ms') ?? 0);
const warmupSteps = Number(argValue('--fake-warmup-steps') ?? 0);
const warmupDelayMs = Number(argValue('--fake-warmup-delay-ms') ?? 50);
const failStart = argv.includes('--fake-fail-start');
const eventLog = argValue('--fake-event-log') || process.env.FAKE_SPLASH_EVENT_LOG || null;
const names = new Set([model, ...aliases]);
let requestNo = 0;

function record(line) {
  if (!eventLog) return;
  try {
    fs.appendFileSync(eventLog, `${line}\n`);
  } catch {
    /* test log is optional */
  }
}

if (!model || !port) {
  console.error('fake-splash: --model and --port are required');
  process.exit(2);
}

// like Splash: no whitespace or URL characters in --served-model-name
for (const alias of aliases) {
  if (!alias || alias !== alias.trim() || /[\s:/?#\[\]@%&]/.test(alias)) {
    console.error(
      'splash serve: error: argument --served-model-name: model alias must be a non-empty name without whitespace or URL delimiters',
    );
    process.exit(2);
  }
}

record(`start ${process.pid} ${model}`);
process.on('exit', (code) => record(`exit ${process.pid} ${model} code=${code}`));

console.log(`Fake Splash starting for ${model} on port ${port} (PID ${process.pid})`);

if (failStart) {
  setTimeout(() => {
    console.error('Fake Splash: absichtlicher Startfehler (--fake-fail-start)');
    process.exit(3);
  }, 20);
} else {
  setTimeout(() => {
    const startServer = () => {
      const listen = () => {
        const server = http.createServer(handle);

        const stop = (signal) => {
          console.log(`Fake Splash received ${signal}, stopping ...`);
          server.close(() => process.exit(0));
          server.closeIdleConnections?.();
          // Hard-exit after a short while if connections remain open.
          setTimeout(() => process.exit(0), 1500).unref();
        };
        process.on('SIGTERM', () => stop('SIGTERM'));
        process.on('SIGINT', () => stop('SIGINT'));

        server.listen(port, '127.0.0.1', () => console.log('Ready'));
      };
      if (Number.isFinite(warmupSteps) && warmupSteps > 0) {
        console.log(`Loading · ${model}`);
        let step = 0;
        const emitWarmup = () => {
          console.log(`Warming up · ${step} of ${warmupSteps} steps`);
          if (step >= warmupSteps) {
            listen();
            return;
          }
          step++;
          setTimeout(emitWarmup, Math.max(0, warmupDelayMs));
        };
        emitWarmup();
        return;
      }
      listen();
    };
    if (downloadDelayMs > 0) {
      const repo = argValue('--fake-download-repo') || model;
      console.log(`Fetching 1 file(s), 2.00 GB, from ${repo}@fake; cached files are reused.`);
      console.log(`Downloading ${repo}: 0.00 of 2.00 GB (0%)`);
      const t0 = Date.now();
      const timer = setInterval(() => {
        const fraction = Math.min(1, (Date.now() - t0) / downloadDelayMs);
        console.log(`Downloading ${repo}: ${(2 * fraction).toFixed(2)} of 2.00 GB (${Math.floor(100 * fraction)}%)`);
        if (fraction >= 1) clearInterval(timer);
      }, Math.max(25, Math.floor(downloadDelayMs / 4)));
      setTimeout(startServer, downloadDelayMs);
    } else {
      startServer();
    }
  }, startDelayMs);
}

function sendJson(res, status, obj) {
  const body = Buffer.from(JSON.stringify(obj));
  res.writeHead(status, { 'content-type': 'application/json', 'content-length': String(body.length) });
  res.end(body);
}

function handle(req, res) {
  const url = new URL(req.url || '/', 'http://localhost');
  const p = url.pathname;

  if (p === '/ready') return sendJson(res, 200, { ready: true, model, pid: process.pid });
  if (p === '/health') return sendJson(res, 200, { status: 'ok' });
  if (p === '/status') return sendJson(res, 200, {
    model,
    pid: process.pid,
    phase: 'ready',
    memory_pressure: 'normal',
    memory_actual: {
      allocated_bytes: 314572800,
      current_bytes: 325058560,
      peak_bytes: 1073741824,
    },
    kv: {
      active_bytes: 1048576,
      allocated_bytes: 2097152,
    },
    memory_plan: {
      device: {
        physical_memory_bytes: 68719476736,
        recommended_max_working_set_bytes: 55662788608,
      },
    },
    memory_governor: {
      host_telemetry: {
        phys_footprint_bytes: 400000000,
        compressed_bytes: 0,
        file_backed_bytes: 0,
        inactive_bytes: 0,
        filecache_min_bytes: 0,
      },
    },
  });
  if (p === '/v1/models' && req.method === 'GET') {
    return sendJson(res, 200, {
      object: 'list',
      data: [model, ...aliases].map((id) => ({
        id,
        object: 'model',
        created: 1,
        owned_by: 'fake-splash',
        root: model,
        pid: process.pid,
      })),
    });
  }

  if (req.method === 'POST' && (
    p === '/v1/chat/completions' ||
    p === '/v1/completions' ||
    p === '/v1/messages' ||
    p === '/v1/messages/count_tokens'
  )) {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      let payload = {};
      try {
        payload = JSON.parse(Buffer.concat(chunks).toString('utf8') || '{}');
      } catch {
        payload = {};
      }
      const requested = payload.model || model;
      if (requested && !names.has(requested)) {
        if (p.startsWith('/v1/messages')) {
          return sendJson(res, 404, {
            type: 'error',
            error: { type: 'not_found_error', message: `model ${requested} not found on this instance` },
          });
        }
        return sendJson(res, 404, {
          error: { message: `model ${requested} not found on this instance`, type: 'invalid_request_error', code: 'model_not_found' },
        });
      }

      const isGeneration = p !== '/v1/messages/count_tokens';
      const inputTokens = Number(payload.fakeInputTokens ?? 100);
      const outputTokens = Number(payload.fakeOutputTokens ?? 5);
      const cachedTokens = Number(payload.fakeCachedTokens ?? 0);
      const ttftMs = Number(payload.fakeTtftMs ?? 10);
      const decodeRate = Number(payload.fakeDecodeTokPerSec ?? 100);
      let no = null;
      if (isGeneration) {
        no = ++requestNo;
        const effort = payload.fakeEffort ?? payload.reasoning_effort ?? 'absent';
        console.log(`Started · request ${no} · input ${inputTokens} · cached ${cachedTokens} · reuse ended: nothing matched · effort ${effort} · thinking on`);
      }
      const usage = p.startsWith('/v1/messages')
        ? { input_tokens: inputTokens, output_tokens: outputTokens, cache_read_input_tokens: cachedTokens }
        : {
            prompt_tokens: inputTokens,
            completion_tokens: outputTokens,
            total_tokens: inputTokens + outputTokens,
            prompt_tokens_details: { cached_tokens: cachedTokens },
          };
      const emitTtft = () => {
        if (!isGeneration) return;
        console.log(`TTFT of request ${no}: ${ttftMs} ms: own prefill ${Math.max(0, ttftMs - 1)}, claim wait 0, decode 0, other prefill 0, unit wait 0, rest 1`);
      };
      const emitDone = () => {
        if (!isGeneration) return;
        console.log(`Done · request ${no} · input ${inputTokens} · cached ${cachedTokens} · output ${outputTokens} · TTFT ${ttftMs}ms · ${decodeRate} tok/s · 1 tok/cycle`);
      };

      if (payload.stream) {
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
        });
        const frame = (step, withUsage = false) => `data: ${JSON.stringify({
          model,
          pid: process.pid,
          step,
          choices: [{ index: 0, delta: { content: `s${step}` } }],
          ...(withUsage && isGeneration ? { usage } : {}),
        })}\n\n`;
        const frames = [frame(1), frame(2), frame(3, true)];
        let i = 0;
        const sendNext = () => {
          if (res.destroyed) return;
          if (i < frames.length) {
            res.write(frames[i]);
            if (i === 0) emitTtft();
            i++;
            setTimeout(sendNext, 40);
          } else {
            emitDone();
            setTimeout(() => {
              if (res.destroyed) return;
              res.write('data: [DONE]\n\n');
              res.end();
            }, isGeneration ? 5 : 0);
          }
        };
        sendNext();
        return;
      }

      const responseDelay = Number(payload.fakeDelayMs || 0);
      setTimeout(() => {
        emitTtft();
        emitDone();
        const send = () => sendJson(res, 200, {
          id: 'fake-completion',
          model,
          pid: process.pid,
          servedModel: requested,
          content: `hello from ${model}`,
          receivedAuth: req.headers.authorization || null,
          receivedApiKey: req.headers['x-api-key'] || null,
          ...(isGeneration ? { usage } : {}),
        });
        if (isGeneration) setTimeout(send, 5);
        else send();
      }, responseDelay);
    });
    return;
  }

  let raw = '';
  req.on('data', (c) => { raw += c; });
  req.on('end', () => {
    sendJson(res, 200, { path: p, method: req.method, model, pid: process.pid });
  });
}
