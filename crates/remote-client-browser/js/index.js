import init, {
  BrowserRemoteClient as WasmRemoteClient,
} from "./generated/remote_client_browser.js";

let wasmReady;

function loadWasm() {
  if (!wasmReady) {
    const wasmUrl = new URL(
      "./generated/remote_client_browser_bg.wasm",
      import.meta.url,
    );
    wasmReady = init({ module_or_path: wasmUrl }).catch((error) => {
      wasmReady = undefined;
      throw error;
    });
  }
  return wasmReady;
}

export class RemoteClientError extends Error {
  constructor(raw) {
    const message =
      raw && typeof raw === "object" && "message" in raw
        ? String(raw.message)
        : String(raw);
    super(message);
    this.name = "RemoteClientError";
    this.kind =
      raw && typeof raw === "object" && typeof raw.kind === "string"
        ? raw.kind
        : "unknown";
    this.status =
      raw && typeof raw === "object" && typeof raw.status === "number"
        ? raw.status
        : null;
    this.code =
      raw && typeof raw === "object" && typeof raw.code === "string"
        ? raw.code
        : null;
  }
}

async function call(operation) {
  try {
    return await operation();
  } catch (error) {
    throw new RemoteClientError(error);
  }
}

export class RemoteClient {
  #inner;

  constructor(inner) {
    this.#inner = inner;
  }

  listRefs() {
    return call(() => this.#inner.listRefs());
  }

  listCommits(revision, limit) {
    return call(() => this.#inner.listCommits(revision, limit));
  }
}

export async function createRemoteClient(baseUri, organization, name) {
  await loadWasm();
  let base = baseUri;
  if (!base) {
    if (typeof globalThis.location?.origin !== "string") {
      throw new RemoteClientError({
        kind: "invalid_base_uri",
        message: "no base URI or browser origin is available",
      });
    }
    base = globalThis.location.origin;
  }
  try {
    return new RemoteClient(new WasmRemoteClient(base, organization, name));
  } catch (error) {
    throw new RemoteClientError(error);
  }
}
