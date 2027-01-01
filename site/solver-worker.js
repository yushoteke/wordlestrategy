/* Worker for the fully static Wordle solver.
 *
 * The WASM kernel computes up to five next guesses from the current candidate
 * set.  It has no host imports; the worker stages data and history in linear
 * memory and calls the exported `solve` (five letters) or `solve6` (six
 * letters) function.  Each word length has its own data directory.
 */

const TOP_GUESSES = 5;
const WORD_LENGTHS = [5, 6];
const ASSET_VERSION = new URL(self.location.href).searchParams.get("v") || "";
const VERSION_QUERY = ASSET_VERSION ? "?v=" + encodeURIComponent(ASSET_VERSION) : "";

let kernelPromise = null;
let kernelLength = 0;

function fail(message) {
  return new Error(message);
}

function decodeWord(words, id, length) {
  const start = id * length;
  let word = "";
  for (let i = 0; i < length; i += 1) {
    word += String.fromCharCode(words[start + i]);
  }
  return word;
}

async function initialise(length) {
  if (!WORD_LENGTHS.includes(length)) {
    throw fail("unsupported word length: " + length);
  }
  const dataDirectory = "./data/" + length + "/";
  const [wordsResponse, tier40Response, tier70Response, levelResponse, familiarityResponse, wasmResponse] = await Promise.all([
    fetch(dataDirectory + "words.bin" + VERSION_QUERY),
    fetch(dataDirectory + "tier40.bin" + VERSION_QUERY),
    fetch(dataDirectory + "tier70.bin" + VERSION_QUERY),
    fetch(dataDirectory + "level.bin" + VERSION_QUERY),
    fetch(dataDirectory + "familiarity.bin" + VERSION_QUERY),
    fetch("./solver.wasm" + VERSION_QUERY),
  ]);

  for (const response of [wordsResponse, tier40Response, tier70Response, levelResponse, familiarityResponse, wasmResponse]) {
    if (!response.ok) {
      throw fail(`Could not load ${response.url} (${response.status})`);
    }
  }

  const [wordsBuffer, tier40Buffer, tier70Buffer, levelBuffer, familiarityBuffer, wasmBuffer] = await Promise.all([
    wordsResponse.arrayBuffer(),
    tier40Response.arrayBuffer(),
    tier70Response.arrayBuffer(),
    levelResponse.arrayBuffer(),
    familiarityResponse.arrayBuffer(),
    wasmResponse.arrayBuffer(),
  ]);

  const words = new Uint8Array(wordsBuffer);
  const tier40 = new Uint8Array(tier40Buffer);
  const tier70 = new Uint8Array(tier70Buffer);
  const levels = new Uint8Array(levelBuffer);
  const familiarity = new Uint8Array(familiarityBuffer);
  if (words.length % length !== 0) {
    throw fail("words.bin has an invalid length");
  }
  const wordCount = words.length / length;
  const maskBytes = Math.ceil(wordCount / 8);
  if (wordCount === 0 || wordCount > 65535) {
    throw fail("words.bin has an unsupported word count");
  }
  if (tier40.length !== maskBytes || tier70.length !== maskBytes) {
    throw fail("tier masks do not match words.bin");
  }
  if (levels.length !== wordCount) {
    throw fail("level.bin does not match words.bin");
  }
  if (familiarity.length !== wordCount * 2) {
    throw fail("familiarity.bin does not match words.bin");
  }

  const { instance } = await WebAssembly.instantiate(wasmBuffer, {});
  const exports = instance.exports;
  const requiredExports = ["memory", "alloc_bytes", "free_bytes", "solve"];
  if (length === 6) requiredExports.push("solve6");
  for (const name of requiredExports) {
    if (!(name in exports)) {
      throw fail(`solver.wasm is missing export ${name}`);
    }
  }

  const wordsPointer = exports.alloc_bytes(words.length);
  if (wordsPointer === 0) {
    throw fail("could not allocate the word table");
  }
  new Uint8Array(exports.memory.buffer, wordsPointer, words.length).set(words);

  const tier40Pointer = exports.alloc_bytes(tier40.length);
  if (tier40Pointer === 0) {
    throw fail("could not allocate the SCOWL 40 mask");
  }
  new Uint8Array(exports.memory.buffer, tier40Pointer, tier40.length).set(tier40);

  const tier70Pointer = exports.alloc_bytes(tier70.length);
  if (tier70Pointer === 0) {
    throw fail("could not allocate the SCOWL 70 mask");
  }
  new Uint8Array(exports.memory.buffer, tier70Pointer, tier70.length).set(tier70);

  const levelsPointer = exports.alloc_bytes(levels.length);
  if (levelsPointer === 0) {
    throw fail("could not allocate the SCOWL source levels");
  }
  new Uint8Array(exports.memory.buffer, levelsPointer, levels.length).set(levels);

  const familiarityPointer = exports.alloc_bytes(familiarity.length);
  if (familiarityPointer === 0) {
    throw fail("could not allocate the word familiarity ranks");
  }
  new Uint8Array(exports.memory.buffer, familiarityPointer, familiarity.length).set(familiarity);

  const outputPointer = exports.alloc_bytes(TOP_GUESSES * 4);
  if (outputPointer === 0) {
    throw fail("could not allocate the guess output buffer");
  }

  return {
    exports,
    words,
    wordCount,
    length,
    wordsPointer,
    tier40Pointer,
    tier70Pointer,
    levelsPointer,
    familiarityPointer,
    outputPointer,
  };
}

function getKernel(length) {
  if (kernelPromise === null || kernelLength !== length) {
    kernelLength = length;
    kernelPromise = initialise(length).catch((error) => {
      if (kernelLength === length) kernelPromise = null;
      throw error;
    });
  }
  return kernelPromise;
}

function encodeHistory(history, length) {
  if (!Array.isArray(history)) {
    throw fail("history must be an array");
  }

  // Five-letter pattern codes fit in one byte; six-letter codes need two.
  const codeBytes = length === 5 ? 1 : 2;
  const stride = length + codeBytes;
  const encoded = new Uint8Array(history.length * stride);
  for (let rowIndex = 0; rowIndex < history.length; rowIndex += 1) {
    const row = history[rowIndex];
    const word = row && row.word;
    const colors = row && row.colors;
    if (typeof word !== "string" || word.length !== length) {
      throw fail("each history word must have " + length + " letters");
    }
    if (!Array.isArray(colors) || colors.length !== length) {
      throw fail("each history row must have " + length + " colors");
    }

    let patternCode = 0;
    let place = 1;
    for (let i = 0; i < length; i += 1) {
      const code = word.charCodeAt(i);
      if (code < 97 || code > 122) {
        throw fail("history words must be lowercase ASCII letters");
      }
      const color = colors[i];
      if (color !== 1 && color !== 2 && color !== 3) {
        throw fail("history colors must be 1, 2, or 3");
      }
      encoded[rowIndex * stride + i] = code;
      patternCode += (color - 1) * place;
      place *= 3;
    }
    if (codeBytes === 1) {
      encoded[rowIndex * stride + length] = patternCode;
    } else {
      encoded[rowIndex * stride + length] = patternCode & 0xff;
      encoded[rowIndex * stride + length + 1] = (patternCode >>> 8) & 0xff;
    }
  }
  return encoded;
}

function solve(message) {
  const kernel = message.kernel;

  const history = encodeHistory(message.history || [], kernel.length);
  const historyPointer = kernel.exports.alloc_bytes(history.length);
  if (historyPointer === 0) {
    throw fail("could not allocate the history buffer");
  }

  try {
    if (history.length > 0) {
      new Uint8Array(kernel.exports.memory.buffer, historyPointer, history.length).set(history);
    }

    const solveExport = kernel.length === 6 ? kernel.exports.solve6 : kernel.exports.solve;
    const packed = solveExport(
      kernel.wordsPointer,
      kernel.wordCount,
      kernel.tier40Pointer,
      kernel.tier70Pointer,
      kernel.levelsPointer,
      kernel.familiarityPointer,
      historyPointer,
      history.length,
      kernel.outputPointer,
      TOP_GUESSES,
    );
    const status = packed & 0x0f;
    const stage = (packed >>> 4) & 0x03;
    const tier = [40, 70, 80][stage] || 40;
    const count = (packed >>> 8) & 0xff;

    if (status === 0 && count > 0) {
      const ids = new Uint32Array(
        kernel.exports.memory.buffer,
        kernel.outputPointer,
        count,
      );
      return {
        ok: true,
        guesses: Array.from(ids, (id) => decodeWord(kernel.words, id, kernel.length)),
        tier,
        cost: kernel.exports.last_cost(),
      };
    }

    if (status === 1) {
      return {
        ok: false,
        error: "These clues do not match any word in the full word list.",
        status: "no_match",
      };
    }

    return {
      ok: false,
      error: "The solver could not process that clue history.",
      status: "invalid",
    };
  } finally {
    kernel.exports.free_bytes(historyPointer, history.length);
  }
}

self.onmessage = async (event) => {
  const message = event.data;
  if (!message || (message.type !== "solve" && message.type !== "load")) {
    return;
  }

  const length = message.length === 6 ? 6 : 5;

  if (message.type === "load") {
    try {
      await getKernel(length);
      self.postMessage({ type: "ready", length });
    } catch (error) {
      self.postMessage({ type: "fatal", length, error: String(error) });
    }
    return;
  }

  const id = message.id;
  try {
    const kernel = await getKernel(length);
    const result = solve({ ...message, kernel });
    self.postMessage({ type: "result", id, ...result });
  } catch (error) {
    self.postMessage({
      type: "result",
      id,
      ok: false,
      error: error instanceof Error ? error.message : String(error),
      status: "fatal",
    });
  }
};
