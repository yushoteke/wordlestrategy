/* Worker for the fully static Wordle solver.
 *
 * The WASM kernel computes up to five next guesses from the current candidate
 * set.  It has no host imports; the worker stages data and history in linear
 * memory and calls the exported `solve` function.
 */

const PATTERN_RADIX = [1, 3, 9, 27, 81];
const TOP_GUESSES = 5;

let kernelPromise = null;

function fail(message) {
  return new Error(message);
}

function decodeWord(words, id) {
  const start = id * 5;
  return String.fromCharCode(
    words[start],
    words[start + 1],
    words[start + 2],
    words[start + 3],
    words[start + 4],
  );
}

async function initialise() {
  const [wordsResponse, tier40Response, tier70Response, levelResponse, familiarityResponse, wasmResponse] = await Promise.all([
    fetch("./data/words.bin"),
    fetch("./data/tier40.bin"),
    fetch("./data/tier70.bin"),
    fetch("./data/level.bin"),
    fetch("./data/familiarity.bin"),
    fetch("./solver.wasm"),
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
  if (words.length % 5 !== 0) {
    throw fail("words.bin has an invalid length");
  }
  const wordCount = words.length / 5;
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
  for (const name of ["memory", "alloc_bytes", "free_bytes", "solve"]) {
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
    wordsPointer,
    tier40Pointer,
    tier70Pointer,
    levelsPointer,
    familiarityPointer,
    outputPointer,
  };
}

function getKernel() {
  if (kernelPromise === null) {
    kernelPromise = initialise().catch((error) => {
      kernelPromise = null;
      throw error;
    });
  }
  return kernelPromise;
}

// Start loading the word data and WASM as soon as the worker is created so
// the first click does not pay for the network round trips.
getKernel()
  .then(() => self.postMessage({ type: "ready" }))
  .catch((error) => self.postMessage({ type: "fatal", error: String(error) }));

function encodeHistory(history) {
  if (!Array.isArray(history)) {
    throw fail("history must be an array");
  }

  const encoded = new Uint8Array(history.length * 6);
  for (let rowIndex = 0; rowIndex < history.length; rowIndex += 1) {
    const row = history[rowIndex];
    const word = row && row.word;
    const colors = row && row.colors;
    if (typeof word !== "string" || word.length !== 5) {
      throw fail("each history word must have five letters");
    }
    if (!Array.isArray(colors) || colors.length !== 5) {
      throw fail("each history row must have five colors");
    }

    let patternCode = 0;
    for (let i = 0; i < 5; i += 1) {
      const code = word.charCodeAt(i);
      if (code < 97 || code > 122) {
        throw fail("history words must be lowercase ASCII letters");
      }
      const color = colors[i];
      if (color !== 1 && color !== 2 && color !== 3) {
        throw fail("history colors must be 1, 2, or 3");
      }
      encoded[rowIndex * 6 + i] = code;
      patternCode += (color - 1) * PATTERN_RADIX[i];
    }
    encoded[rowIndex * 6 + 5] = patternCode;
  }
  return encoded;
}

function solve(message) {
  const kernel = message.kernel;

  const history = encodeHistory(message.history || []);
  const historyPointer = kernel.exports.alloc_bytes(history.length);
  if (historyPointer === 0) {
    throw fail("could not allocate the history buffer");
  }

  try {
    if (history.length > 0) {
      new Uint8Array(kernel.exports.memory.buffer, historyPointer, history.length).set(history);
    }

    const packed = kernel.exports.solve(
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
        guesses: Array.from(ids, (id) => decodeWord(kernel.words, id)),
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
  if (!message || message.type !== "solve") {
    return;
  }

  const id = message.id;
  try {
    const kernel = await getKernel();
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
