import { vi } from 'vitest';

interface MockGlContext {
  gl: WebGL2RenderingContext;
  texSubImage2D: ReturnType<typeof vi.fn>;
  texImage2D: ReturnType<typeof vi.fn>;
  getError: ReturnType<typeof vi.fn>;
  deleteTexture: ReturnType<typeof vi.fn>;
  deleteVertexArray: ReturnType<typeof vi.fn>;
  deleteProgram: ReturnType<typeof vi.fn>;
  failNextTexCreate: boolean;
  nextTexImageError: number;
  nextTexSubImageError: number;
  nextDrawError: number;
}

export function createMockGl(): MockGlContext {
  const deleteTexture = vi.fn();
  const deleteVertexArray = vi.fn();
  const deleteProgram = vi.fn();
  let pendingGlError = 0;
  const state: MockGlContext = {
    gl: null as unknown as WebGL2RenderingContext,
    texSubImage2D: vi.fn(() => {
      if (state.nextTexSubImageError !== 0) {
        pendingGlError = state.nextTexSubImageError;
        state.nextTexSubImageError = 0;
      }
    }),
    texImage2D: vi.fn(() => {
      if (state.nextTexImageError !== 0) {
        pendingGlError = state.nextTexImageError;
        state.nextTexImageError = 0;
      }
    }),
    getError: vi.fn(() => {
      const err = pendingGlError;
      pendingGlError = 0;
      return err;
    }),
    deleteTexture,
    deleteVertexArray,
    deleteProgram,
    failNextTexCreate: false,
    nextTexImageError: 0,
    nextTexSubImageError: 0,
    nextDrawError: 0,
  };
  const { texSubImage2D, texImage2D, getError } = state;

  const glObj = {
    NO_ERROR: 0,
    OUT_OF_MEMORY: 0x0505,
    MAX_RENDERBUFFER_SIZE: 0x84e8,
    FRAMEBUFFER_COMPLETE: 0x8cd5,
    createFramebuffer: vi.fn(() => ({})),
    createRenderbuffer: vi.fn(() => ({})),
    bindFramebuffer: vi.fn(),
    bindRenderbuffer: vi.fn(),
    renderbufferStorage: vi.fn(),
    framebufferRenderbuffer: vi.fn(),
    checkFramebufferStatus: vi.fn(() => 0x8cd5),
    readPixels: vi.fn(),
    deleteRenderbuffer: vi.fn(),
    deleteFramebuffer: vi.fn(),
    MAX_TEXTURE_SIZE: 0x0d33,
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    TEXTURE0: 0x84c0,
    TEXTURE1: 0x84c1,
    TEXTURE2: 0x84c2,
    TEXTURE_2D: 0x0de1,
    TEXTURE_MIN_FILTER: 0x2801,
    TEXTURE_MAG_FILTER: 0x2800,
    TEXTURE_WRAP_S: 0x2802,
    TEXTURE_WRAP_T: 0x2803,
    NEAREST: 0x2600,
    CLAMP_TO_EDGE: 0x812f,
    UNPACK_ALIGNMENT: 0x0cf5,
    RGBA8UI: 0x8d7c,
    RGBA8: 0x8058,
    RGBA: 0x1908,
    RGBA_INTEGER: 0x8d99,
    UNSIGNED_BYTE: 0x1401,
    TRIANGLE_STRIP: 0x0005,
    drawingBufferWidth: 400,
    drawingBufferHeight: 300,
    getParameter: vi.fn((pname: number) => (pname === 0x0d33 || pname === 0x84e8 ? 2048 : 0)),
    createShader: vi.fn(() => ({})),
    shaderSource: vi.fn(),
    compileShader: vi.fn(),
    getShaderParameter: vi.fn(() => true),
    getShaderInfoLog: vi.fn(() => ''),
    deleteShader: vi.fn(),
    createProgram: vi.fn(() => ({})),
    attachShader: vi.fn(),
    linkProgram: vi.fn(),
    getProgramParameter: vi.fn(() => true),
    getProgramInfoLog: vi.fn(() => ''),
    deleteProgram,
    useProgram: vi.fn(),
    createVertexArray: vi.fn(() => ({})),
    bindVertexArray: vi.fn(),
    deleteVertexArray,
    createTexture: vi.fn(() => (state.failNextTexCreate ? null : {})),
    bindTexture: vi.fn(),
    activeTexture: vi.fn(),
    texParameteri: vi.fn(),
    pixelStorei: vi.fn(),
    texImage2D,
    texSubImage2D,
    deleteTexture,
    getUniformLocation: vi.fn((_prog: unknown, name: string) => name),
    uniform1i: vi.fn(),
    uniform1ui: vi.fn(),
    uniform1f: vi.fn(),
    uniform2f: vi.fn(),
    uniform2i: vi.fn(),
    uniform3f: vi.fn(),
    uniform3fv: vi.fn(),
    viewport: vi.fn(),
    drawArrays: vi.fn(() => {
      if (state.nextDrawError !== 0) {
        pendingGlError = state.nextDrawError;
        state.nextDrawError = 0;
      }
    }),
    getError,
    isContextLost: vi.fn(() => false),
  };

  state.gl = glObj as unknown as WebGL2RenderingContext;
  return state;
}

export function createMockCanvas(gl: WebGL2RenderingContext | null) {
  const listeners = new Map<string, Set<(e: Event) => void>>();
  const canvas = {
    width: 0,
    height: 0,
    getContext: vi.fn(() => gl),
    getBoundingClientRect: vi.fn(() => ({ width: 400, height: 300, left: 0, top: 0 })),
    addEventListener: vi.fn((type: string, cb: (e: Event) => void) => {
      let set = listeners.get(type);
      if (!set) {
        set = new Set();
        listeners.set(type, set);
      }
      set.add(cb);
    }),
    removeEventListener: vi.fn((type: string, cb: (e: Event) => void) => {
      listeners.get(type)?.delete(cb);
    }),
  };
  const emit = (type: string) => {
    const event = { preventDefault: vi.fn() } as unknown as Event;
    for (const cb of listeners.get(type) ?? []) {
      cb(event);
    }
    return event;
  };
  return { canvas: canvas as unknown as HTMLCanvasElement, emit, listeners };
}
