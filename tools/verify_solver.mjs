/*
 * Verification harness for site/solver.wasm and site/data/*.
 * Stages buffers like site/solver-worker.js, calls the 10-argument solve(),
 * decodes the packed result and filters candidates independently. Scenarios:
 * intro (status 0, stage 1, [intro]); bough-dough (status 0, stage 0, candidates {bough,dough}, guesses [dough,bough]).
 */

import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const RADIX = [1, 3, 9, 27, 81];
const TOP_GUESSES = 5;
const COLOR_CODES = { green: 1, yellow: 2, grey: 3 };
const STATUS_NAMES = ["ok", "no match", "invalid input"];
const STAGE_NAMES = ["SCOWL 40", "SCOWL 70", "SCOWL 80"];
const VALID_LEVELS = new Set([10, 20, 35, 40, 50, 55, 60, 70, 80]);

const SCENARIOS = {
  intro: {
    history: [
      { word: "lanes", colors: ["grey", "grey", "yellow", "grey", "grey"] },
      { word: "droit", colors: ["grey", "yellow", "yellow", "yellow", "yellow"] },
      { word: "nitro", colors: ["yellow", "yellow", "green", "green", "green"] },
    ],
    expectStatus: 0, expectStage: 1, expectCandidates: ["intro"], expectGuessOrder: ["intro"],
  },
  "bough-dough": {
    history: [
      { word: "lanes", colors: ["grey", "grey", "grey", "grey", "grey"] },
      { word: "court", colors: ["grey", "green", "green", "grey", "grey"] },
    ],
    expectStatus: 0, expectStage: 0, expectCandidates: ["bough", "dough"], expectGuessOrder: ["dough", "bough"],
    familiarityOrder: [["dough", "bough"]],
  },
};

const DATA_FILES = {
  words: "site/data/words.bin",
  tier40: "site/data/tier40.bin",
  tier70: "site/data/tier70.bin",
  levels: "site/data/level.bin",
  familiarity: "site/data/familiarity.bin",
  wasm: "site/solver.wasm",
};

const USAGE = "usage: node tools/verify_solver.mjs [--scenario intro|bough-dough|all] [--expect-status N]\n"
  + "       [--expect-candidate WORD] [--expect-guess-order W1,W2]\n"
  + "       (scenario defaults to all; explicit expectations are additional to the scenario's)";

const hasBit = (mask, wordId) => (mask[wordId >> 3] & (1 << (wordId & 7))) !== 0;
const toHex = (bytes) => Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
const sameWords = (left, right) => {
  const a = new Set(left), b = new Set(right);
  return a.size === b.size && [...a].every((word) => b.has(word));
};
const hasPrefix = (actual, expected) => expected.every((word, index) => actual[index] === word);

function parseArgs(argv) {
  const options = { scenario: "all", expectStatus: null, expectCandidates: [], expectGuessOrder: null, help: false };
  for (let i = 0; i < argv.length; i += 1) {
    const argument = argv[i];
    const equals = argument.startsWith("--") ? argument.indexOf("=") : -1;
    const flag = equals === -1 ? argument : argument.slice(0, equals);
    const inline = equals === -1 ? null : argument.slice(equals + 1);
    const takeValue = () => {
      if (inline !== null) return inline;
      i += 1;
      if (i >= argv.length) throw new Error(`${flag} requires a value`);
      return argv[i];
    };
    if (flag === "--help" || flag === "-h") {
      options.help = true;
    } else if (flag === "--scenario") {
      options.scenario = takeValue();
      if (!["intro", "bough-dough", "all"].includes(options.scenario)) throw new Error("--scenario must be intro, bough-dough, or all");
    } else if (flag === "--expect-status") {
      const text = takeValue();
      const status = Number(text);
      if (text.trim() === "" || !Number.isInteger(status) || status < 0 || status > 2) throw new Error("--expect-status must be 0, 1, or 2");
      options.expectStatus = status;
    } else if (flag === "--expect-candidate") {
      options.expectCandidates.push(takeValue());
    } else if (flag === "--expect-guess-order") {
      options.expectGuessOrder = takeValue().split(",").map((word) => word.trim());
    } else {
      throw new Error(`unknown argument: ${argument}`);
    }
  }
  for (const word of [...options.expectCandidates, ...(options.expectGuessOrder ?? [])])
    if (!/^[a-z]{5}$/.test(word)) throw new Error(`expected word must be lowercase five letters: ${JSON.stringify(word)}`);
  return options;
}

function loadBinaries() {
  const files = {};
  for (const [name, relPath] of Object.entries(DATA_FILES)) {
    files[name] = Uint8Array.from(readFileSync(path.join(ROOT, relPath)));
  }
  return files;
}

function validateData(files) {
  const errors = [];
  const wordCount = Math.floor(files.words.length / 5);
  const maskBytes = Math.ceil(wordCount / 8);
  if (files.words.length % 5 !== 0) errors.push(`words.bin length ${files.words.length} is not a multiple of 5`);
  if (wordCount < 1 || wordCount > 65535) errors.push(`word count ${wordCount} is outside 1..65535`);
  if (files.tier40.length !== maskBytes) errors.push(`tier40.bin has ${files.tier40.length} bytes, expected ${maskBytes}`);
  if (files.tier70.length !== maskBytes) errors.push(`tier70.bin has ${files.tier70.length} bytes, expected ${maskBytes}`);
  if (files.levels.length !== wordCount) errors.push(`level.bin has ${files.levels.length} bytes, expected ${wordCount}`);
  if (files.familiarity.length !== wordCount * 2) errors.push(`familiarity.bin has ${files.familiarity.length} bytes, expected ${wordCount * 2}`);
  if (errors.length > 0) return { errors };

  const words = Array.from({ length: wordCount }, (_, id) =>
    String.fromCharCode(...files.words.subarray(id * 5, id * 5 + 5)),
  );
  if (words.some((word) => !/^[a-z]{5}$/.test(word))) errors.push("word table contains an invalid five-letter word");
  if (words.some((word, id) => id > 0 && !(words[id - 1] < word))) errors.push("word table is not strictly sorted and duplicate-free");

  let count40 = 0;
  let count70 = 0;
  let nestingOk = true;
  let levelsOk = true;
  let missingFamiliarity = 0;
  const familiarity = new Uint16Array(wordCount);
  for (let id = 0; id < wordCount; id += 1) {
    const in40 = hasBit(files.tier40, id);
    const in70 = hasBit(files.tier70, id);
    count40 += in40 ? 1 : 0;
    count70 += in70 ? 1 : 0;
    if (in40 && !in70) nestingOk = false;
    const level = files.levels[id];
    const [minimum, maximum] = in40 ? [10, 40] : in70 ? [41, 70] : [71, 80];
    if (!VALID_LEVELS.has(level) || level < minimum || level > maximum) levelsOk = false;
    // familiarity.bin is little-endian u16 per word; 65535 means missing.
    const familiar = files.familiarity[id * 2] | (files.familiarity[id * 2 + 1] << 8);
    familiarity[id] = familiar;
    if (familiar === 65535) missingFamiliarity += 1;
  }
  if (!nestingOk) errors.push("tier40 mask is not a subset of tier70");
  if (!levelsOk) errors.push("level.bin has a value outside the known SCOWL levels or inconsistent with its tier");
  return { errors, words, wordCount, maskBytes, count40, count70, familiarity, missingFamiliarity };
}

function buildHistory(rows) {
  return rows.map((row) => ({
    word: row.word,
    colors: row.colors.map((name) => {
      if (!(name in COLOR_CODES)) throw new Error(`unknown history color: ${name}`);
      return COLOR_CODES[name];
    }),
  }));
}

function encodeHistory(history) {
  const bytes = new Uint8Array(history.length * 6);
  history.forEach((row, index) => {
    let pattern = 0;
    for (let i = 0; i < 5; i += 1) {
      bytes[index * 6 + i] = row.word.charCodeAt(i);
      pattern += (row.colors[i] - 1) * RADIX[i];
    }
    bytes[index * 6 + 5] = pattern;
  });
  return bytes;
}

// Returns 1=green, 2=yellow, 3=grey using standard Wordle scoring.
function scoreGuess(guess, answer) {
  const result = [3, 3, 3, 3, 3];
  const remaining = {};
  for (let i = 0; i < 5; i += 1) {
    if (guess[i] === answer[i]) result[i] = 1;
    else remaining[answer[i]] = (remaining[answer[i]] || 0) + 1;
  }
  for (let i = 0; i < 5; i += 1) {
    if (result[i] === 1) continue;
    const letter = guess[i];
    if (remaining[letter] > 0) {
      result[i] = 2;
      remaining[letter] -= 1;
    }
  }
  return result;
}

function matchesHistory(word, history) {
  return history.every((row) =>
    scoreGuess(row.word, word).every((color, i) => color === row.colors[i]),
  );
}

async function runSolver(files, words, historyBytes) {
  const { instance } = await WebAssembly.instantiate(files.wasm, {});
  const wasm = instance.exports;
  for (const name of ["memory", "alloc_bytes", "free_bytes", "solve", "last_cost"])
    if (!(name in wasm)) throw new Error(`solver.wasm is missing export ${name}`);

  const stageBytes = (bytes) => {
    const pointer = wasm.alloc_bytes(bytes.length);
    if (pointer === 0) throw new Error(`alloc_bytes(${bytes.length}) returned 0`);
    new Uint8Array(wasm.memory.buffer, pointer, bytes.length).set(bytes);
    return pointer;
  };

  // Allocation order mirrors site/solver-worker.js initialise(): words, tier40,
  // tier70, levels, familiarity, output (TOP_GUESSES * 4), then history per solve.
  const wordsPtr = stageBytes(files.words);
  const tier40Ptr = stageBytes(files.tier40);
  const tier70Ptr = stageBytes(files.tier70);
  const levelsPtr = stageBytes(files.levels);
  const familiarityPtr = stageBytes(files.familiarity);
  const outputPtr = wasm.alloc_bytes(TOP_GUESSES * 4);
  if (outputPtr === 0) throw new Error("alloc_bytes for the guess output buffer returned 0");
  const historyPtr = stageBytes(historyBytes);

  let packed;
  try {
    packed = wasm.solve(
      wordsPtr, words.length, tier40Ptr, tier70Ptr, levelsPtr, familiarityPtr,
      historyPtr, historyBytes.length, outputPtr, TOP_GUESSES,
    );
    const status = packed & 0x0f;
    const stage = (packed >>> 4) & 0x03;
    const tier = [40, 70, 80][stage] || 40;
    const count = (packed >>> 8) & 0xff;
    const guessIds = status === 0 && count > 0
      ? Array.from(new Uint32Array(wasm.memory.buffer, outputPtr, Math.min(count, TOP_GUESSES)))
      : [];
    const guesses = guessIds.map((id) => words[id]);
    const lastCost = wasm.last_cost();
    return {
      packed, status, stage, tier, count, guessIds, guesses, lastCost,
      wordsPtr, tier40Ptr, tier70Ptr, levelsPtr, familiarityPtr, outputPtr, historyPtr,
    };
  } finally {
    wasm.free_bytes(historyPtr, historyBytes.length);
  }
}

function analyzeCandidates(words, files, history) {
  const matches = [];
  for (let id = 0; id < words.length; id += 1) {
    if (!matchesHistory(words[id], history)) continue;
    matches.push({ id, word: words[id], in40: hasBit(files.tier40, id), in70: hasBit(files.tier70, id) });
  }
  const tier40 = matches.filter((match) => match.in40);
  const tier70 = matches.filter((match) => match.in70);
  return {
    matches,
    tier40,
    tier70,
    expectedStage: tier40.length > 0 ? 0 : tier70.length > 0 ? 1 : 2,
    expectedStatus: matches.length > 0 ? 0 : 1,
  };
}

function fail(problems) {
  const noun = problems.length === 1 ? "issue" : "issues";
  console.log(`\nRESULT: FAIL (${problems.length} ${noun})`);
  for (const problem of problems) console.log(`  - ${problem}`);
  process.exitCode = 1;
}

async function runScenario(name, scenario, files, words, familiarity, options) {
  const problems = [];
  const history = buildHistory(scenario.history);
  const historyBytes = encodeHistory(history);
  const historySummary = history.map((row, index) => `${row.word.toUpperCase()} [${row.colors.join(",")}]->${historyBytes[index * 6 + 5]}`).join("; ");

  console.log(`\n== scenario: ${name} ==`);
  console.log(`history (green=1, yellow=2, grey=3): ${historySummary}; hex=${toHex(historyBytes)}`);

  const result = await runSolver(files, words, historyBytes);
  const staging = ["words", "tier40", "tier70", "levels", "familiarity", "output", "history"].map((field) => `${field}@0x${result[`${field}Ptr`].toString(16)}`).join(" ");
  const packed = `0x${(result.packed >>> 0).toString(16).padStart(8, "0")}`;
  console.log(`staging: ${staging}`);
  console.log(`solve: packed=${packed} status=${result.status} (${STATUS_NAMES[result.status] ?? "unknown"}) stage=${result.stage} (${STAGE_NAMES[result.stage] ?? "unknown"}) tier=${result.tier} count=${result.count} last_cost=${result.lastCost}`);
  console.log(`guesses: [${result.guesses.join(", ")}] ids=[${result.guessIds.join(", ")}]`);

  const analysis = analyzeCandidates(words, files, history);
  const atStage = result.stage === 0 ? analysis.tier40 : result.stage === 1 ? analysis.tier70 : analysis.matches;
  const actualCandidates = atStage.map((match) => match.word);
  const formatMatches = (matches) => `[${matches.map((match) => `${match.word}#${match.id}`).join(", ")}]`;
  console.log(`candidates (independent Wordle scoring): tier40=${formatMatches(analysis.tier40)} tier70=${formatMatches(analysis.tier70)} all=${formatMatches(analysis.matches)}; expected status=${analysis.expectedStatus} stage=${analysis.expectedStage}`);
  console.log(`candidates at reported stage ${result.stage}: ${formatMatches(atStage)}`);

  for (const [lower, higher] of scenario.familiarityOrder ?? []) {
    const low = words.indexOf(lower);
    const high = words.indexOf(higher);
    const [lowValue, highValue] = [low === -1 ? 65535 : familiarity[low], high === -1 ? 65535 : familiarity[high]];
    const ok = low !== -1 && high !== -1 && lowValue < highValue;
    console.log(`familiarity rank: ${lower}=${lowValue} < ${higher}=${highValue}: ${ok ? "OK" : "FAIL"}`);
    if (!ok) problems.push(`familiarity rank requires ${lower} < ${higher}`);
  }

  if (result.count > TOP_GUESSES || (result.status === 0 ? result.count === 0 : result.count !== 0)) problems.push(`count ${result.count} is invalid for status ${result.status} (top-k ${TOP_GUESSES})`);
  if (result.status !== analysis.expectedStatus || result.status !== scenario.expectStatus) problems.push(`status ${result.status} (independent filter ${analysis.expectedStatus}, scenario ${scenario.expectStatus})`);
  if (result.stage !== analysis.expectedStage || result.stage !== scenario.expectStage) problems.push(`stage ${result.stage} (independent filter ${analysis.expectedStage}, scenario ${scenario.expectStage})`);
  if (!sameWords(actualCandidates, scenario.expectCandidates)) problems.push(`expected candidates {${scenario.expectCandidates.join(", ")}}, got {${actualCandidates.join(", ")}}`);
  if (!hasPrefix(result.guesses, scenario.expectGuessOrder)) problems.push(`expected guesses to start with [${scenario.expectGuessOrder.join(", ")}], got [${result.guesses.join(", ")}]`);
  if (!result.guessIds.every((id) => Number.isInteger(id) && id >= 0 && id < words.length && (result.stage === 2 || hasBit(files.tier70, id)))) problems.push(`a returned guess is outside the word table or not allowed at stage ${result.stage}`);

  if (options.expectStatus !== null && result.status !== options.expectStatus) problems.push(`expected status ${options.expectStatus}, got ${result.status}`);
  for (const word of options.expectCandidates) if (!actualCandidates.includes(word)) problems.push(`expected candidate "${word}" at stage ${result.stage}; candidates=[${actualCandidates.join(", ")}]`);
  if (options.expectGuessOrder && !hasPrefix(result.guesses, options.expectGuessOrder)) problems.push(`expected guesses to start with [${options.expectGuessOrder.join(", ")}], got [${result.guesses.join(", ")}]`);

  return problems;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) {
    console.log(USAGE);
    return;
  }

  const files = loadBinaries();
  console.log("Wordlestrategy solver verification");
  const validation = validateData(files);
  if (validation.errors.length > 0) {
    console.log("data: FAILED");
    fail(validation.errors);
    return;
  }
  const { words, wordCount, maskBytes, count40, count70, familiarity, missingFamiliarity } = validation;
  console.log(`data: OK - ${wordCount} words (${files.words.length} B), ${maskBytes}-byte tier masks, ${files.levels.length} levels; tier40=${count40}, tier70=${count70}`);
  console.log(`familiarity: ${wordCount} u16 LE entries; present=${wordCount - missingFamiliarity}, missing=${missingFamiliarity} (65535)`);

  const scenarioNames = options.scenario === "all" ? Object.keys(SCENARIOS) : [options.scenario];
  const problems = [];
  for (const name of scenarioNames) {
    const scenarioProblems = await runScenario(name, SCENARIOS[name], files, words, familiarity, options);
    if (scenarioProblems.length === 0) console.log(`scenario ${name}: PASS`);
    else {
      console.log(`scenario ${name}: FAIL (${scenarioProblems.length})`);
      for (const problem of scenarioProblems) problems.push(`[${name}] ${problem}`);
    }
  }

  if (problems.length > 0) fail(problems);
  else console.log("\nRESULT: PASS");
}

main().catch((error) => {
  console.error(`ERROR: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});
