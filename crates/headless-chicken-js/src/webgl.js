// WebGL: contexts that draw in memory, without a graphics card. Loaded the
// first time a page asks a canvas for one. The work happens in Rust (gl.rs);
// this file checks arguments, keeps the objects pages hold, and answers what
// needs no drawing.
__headless_chicken_withInternals((I) => {
  "use strict";
  const { F, Event } = I;

  // Names and values (hexadecimal) of the constants.
  const GL1 = `
    DEPTH_BUFFER_BIT 100 STENCIL_BUFFER_BIT 400 COLOR_BUFFER_BIT 4000 POINTS 0 LINES 1 LINE_LOOP 2 LINE_STRIP 3
    TRIANGLES 4 TRIANGLE_STRIP 5 TRIANGLE_FAN 6 ZERO 0 ONE 1 SRC_COLOR 300 ONE_MINUS_SRC_COLOR 301 SRC_ALPHA 302
    ONE_MINUS_SRC_ALPHA 303 DST_ALPHA 304 ONE_MINUS_DST_ALPHA 305 DST_COLOR 306 ONE_MINUS_DST_COLOR 307
    SRC_ALPHA_SATURATE 308 FUNC_ADD 8006 BLEND_EQUATION 8009 BLEND_EQUATION_RGB 8009 BLEND_EQUATION_ALPHA 883d
    FUNC_SUBTRACT 800a FUNC_REVERSE_SUBTRACT 800b BLEND_DST_RGB 80c8 BLEND_SRC_RGB 80c9 BLEND_DST_ALPHA 80ca
    BLEND_SRC_ALPHA 80cb CONSTANT_COLOR 8001 ONE_MINUS_CONSTANT_COLOR 8002 CONSTANT_ALPHA 8003
    ONE_MINUS_CONSTANT_ALPHA 8004 BLEND_COLOR 8005 ARRAY_BUFFER 8892 ELEMENT_ARRAY_BUFFER 8893
    ARRAY_BUFFER_BINDING 8894 ELEMENT_ARRAY_BUFFER_BINDING 8895 STREAM_DRAW 88e0 STATIC_DRAW 88e4 DYNAMIC_DRAW 88e8
    BUFFER_SIZE 8764 BUFFER_USAGE 8765 CURRENT_VERTEX_ATTRIB 8626 FRONT 404 BACK 405 FRONT_AND_BACK 408 CULL_FACE b44
    BLEND be2 DITHER bd0 STENCIL_TEST b90 DEPTH_TEST b71 SCISSOR_TEST c11 POLYGON_OFFSET_FILL 8037
    SAMPLE_ALPHA_TO_COVERAGE 809e SAMPLE_COVERAGE 80a0 NO_ERROR 0 INVALID_ENUM 500 INVALID_VALUE 501
    INVALID_OPERATION 502 OUT_OF_MEMORY 505 CW 900 CCW 901 LINE_WIDTH b21 ALIASED_POINT_SIZE_RANGE 846d
    ALIASED_LINE_WIDTH_RANGE 846e CULL_FACE_MODE b45 FRONT_FACE b46 DEPTH_RANGE b70 DEPTH_WRITEMASK b72
    DEPTH_CLEAR_VALUE b73 DEPTH_FUNC b74 STENCIL_CLEAR_VALUE b91 STENCIL_FUNC b92 STENCIL_FAIL b94
    STENCIL_PASS_DEPTH_FAIL b95 STENCIL_PASS_DEPTH_PASS b96 STENCIL_REF b97 STENCIL_VALUE_MASK b93
    STENCIL_WRITEMASK b98 STENCIL_BACK_FUNC 8800 STENCIL_BACK_FAIL 8801 STENCIL_BACK_PASS_DEPTH_FAIL 8802
    STENCIL_BACK_PASS_DEPTH_PASS 8803 STENCIL_BACK_REF 8ca3 STENCIL_BACK_VALUE_MASK 8ca4 STENCIL_BACK_WRITEMASK 8ca5
    VIEWPORT ba2 SCISSOR_BOX c10 COLOR_CLEAR_VALUE c22 COLOR_WRITEMASK c23 UNPACK_ALIGNMENT cf5 PACK_ALIGNMENT d05
    MAX_TEXTURE_SIZE d33 MAX_VIEWPORT_DIMS d3a SUBPIXEL_BITS d50 RED_BITS d52 GREEN_BITS d53 BLUE_BITS d54
    ALPHA_BITS d55 DEPTH_BITS d56 STENCIL_BITS d57 POLYGON_OFFSET_UNITS 2a00 POLYGON_OFFSET_FACTOR 8038
    TEXTURE_BINDING_2D 8069 SAMPLE_BUFFERS 80a8 SAMPLES 80a9 SAMPLE_COVERAGE_VALUE 80aa SAMPLE_COVERAGE_INVERT 80ab
    COMPRESSED_TEXTURE_FORMATS 86a3 DONT_CARE 1100 FASTEST 1101 NICEST 1102 GENERATE_MIPMAP_HINT 8192 BYTE 1400
    UNSIGNED_BYTE 1401 SHORT 1402 UNSIGNED_SHORT 1403 INT 1404 UNSIGNED_INT 1405 FLOAT 1406 DEPTH_COMPONENT 1902
    ALPHA 1906 RGB 1907 RGBA 1908 LUMINANCE 1909 LUMINANCE_ALPHA 190a UNSIGNED_SHORT_4_4_4_4 8033
    UNSIGNED_SHORT_5_5_5_1 8034 UNSIGNED_SHORT_5_6_5 8363 FRAGMENT_SHADER 8b30 VERTEX_SHADER 8b31
    MAX_VERTEX_ATTRIBS 8869 MAX_VERTEX_UNIFORM_VECTORS 8dfb MAX_VARYING_VECTORS 8dfc
    MAX_COMBINED_TEXTURE_IMAGE_UNITS 8b4d MAX_VERTEX_TEXTURE_IMAGE_UNITS 8b4c MAX_TEXTURE_IMAGE_UNITS 8872
    MAX_FRAGMENT_UNIFORM_VECTORS 8dfd SHADER_TYPE 8b4f DELETE_STATUS 8b80 LINK_STATUS 8b82 VALIDATE_STATUS 8b83
    ATTACHED_SHADERS 8b85 ACTIVE_UNIFORMS 8b86 ACTIVE_ATTRIBUTES 8b89 SHADING_LANGUAGE_VERSION 8b8c
    CURRENT_PROGRAM 8b8d NEVER 200 LESS 201 EQUAL 202 LEQUAL 203 GREATER 204 NOTEQUAL 205 GEQUAL 206 ALWAYS 207
    KEEP 1e00 REPLACE 1e01 INCR 1e02 DECR 1e03 INVERT 150a INCR_WRAP 8507 DECR_WRAP 8508 VENDOR 1f00 RENDERER 1f01
    VERSION 1f02 NEAREST 2600 LINEAR 2601 NEAREST_MIPMAP_NEAREST 2700 LINEAR_MIPMAP_NEAREST 2701
    NEAREST_MIPMAP_LINEAR 2702 LINEAR_MIPMAP_LINEAR 2703 TEXTURE_MAG_FILTER 2800 TEXTURE_MIN_FILTER 2801
    TEXTURE_WRAP_S 2802 TEXTURE_WRAP_T 2803 TEXTURE_2D de1 TEXTURE 1702 TEXTURE_CUBE_MAP 8513
    TEXTURE_BINDING_CUBE_MAP 8514 TEXTURE_CUBE_MAP_POSITIVE_X 8515 TEXTURE_CUBE_MAP_NEGATIVE_X 8516
    TEXTURE_CUBE_MAP_POSITIVE_Y 8517 TEXTURE_CUBE_MAP_NEGATIVE_Y 8518 TEXTURE_CUBE_MAP_POSITIVE_Z 8519
    TEXTURE_CUBE_MAP_NEGATIVE_Z 851a MAX_CUBE_MAP_TEXTURE_SIZE 851c TEXTURE0 84c0 TEXTURE1 84c1 TEXTURE2 84c2
    TEXTURE3 84c3 TEXTURE4 84c4 TEXTURE5 84c5 TEXTURE6 84c6 TEXTURE7 84c7 TEXTURE8 84c8 TEXTURE9 84c9 TEXTURE10 84ca
    TEXTURE11 84cb TEXTURE12 84cc TEXTURE13 84cd TEXTURE14 84ce TEXTURE15 84cf TEXTURE16 84d0 TEXTURE17 84d1
    TEXTURE18 84d2 TEXTURE19 84d3 TEXTURE20 84d4 TEXTURE21 84d5 TEXTURE22 84d6 TEXTURE23 84d7 TEXTURE24 84d8
    TEXTURE25 84d9 TEXTURE26 84da TEXTURE27 84db TEXTURE28 84dc TEXTURE29 84dd TEXTURE30 84de TEXTURE31 84df
    ACTIVE_TEXTURE 84e0 REPEAT 2901 CLAMP_TO_EDGE 812f MIRRORED_REPEAT 8370 FLOAT_VEC2 8b50 FLOAT_VEC3 8b51
    FLOAT_VEC4 8b52 INT_VEC2 8b53 INT_VEC3 8b54 INT_VEC4 8b55 BOOL 8b56 BOOL_VEC2 8b57 BOOL_VEC3 8b58 BOOL_VEC4 8b59
    FLOAT_MAT2 8b5a FLOAT_MAT3 8b5b FLOAT_MAT4 8b5c SAMPLER_2D 8b5e SAMPLER_CUBE 8b60 VERTEX_ATTRIB_ARRAY_ENABLED 8622
    VERTEX_ATTRIB_ARRAY_SIZE 8623 VERTEX_ATTRIB_ARRAY_STRIDE 8624 VERTEX_ATTRIB_ARRAY_TYPE 8625
    VERTEX_ATTRIB_ARRAY_NORMALIZED 886a VERTEX_ATTRIB_ARRAY_POINTER 8645 VERTEX_ATTRIB_ARRAY_BUFFER_BINDING 889f
    IMPLEMENTATION_COLOR_READ_TYPE 8b9a IMPLEMENTATION_COLOR_READ_FORMAT 8b9b COMPILE_STATUS 8b81 LOW_FLOAT 8df0
    MEDIUM_FLOAT 8df1 HIGH_FLOAT 8df2 LOW_INT 8df3 MEDIUM_INT 8df4 HIGH_INT 8df5 FRAMEBUFFER 8d40 RENDERBUFFER 8d41
    RGBA4 8056 RGB5_A1 8057 RGBA8 8058 RGB565 8d62 DEPTH_COMPONENT16 81a5 STENCIL_INDEX8 8d48 DEPTH_STENCIL 84f9
    RENDERBUFFER_WIDTH 8d42 RENDERBUFFER_HEIGHT 8d43 RENDERBUFFER_INTERNAL_FORMAT 8d44 RENDERBUFFER_RED_SIZE 8d50
    RENDERBUFFER_GREEN_SIZE 8d51 RENDERBUFFER_BLUE_SIZE 8d52 RENDERBUFFER_ALPHA_SIZE 8d53 RENDERBUFFER_DEPTH_SIZE 8d54
    RENDERBUFFER_STENCIL_SIZE 8d55 FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE 8cd0 FRAMEBUFFER_ATTACHMENT_OBJECT_NAME 8cd1
    FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL 8cd2 FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE 8cd3 COLOR_ATTACHMENT0 8ce0
    DEPTH_ATTACHMENT 8d00 STENCIL_ATTACHMENT 8d20 DEPTH_STENCIL_ATTACHMENT 821a NONE 0 FRAMEBUFFER_COMPLETE 8cd5
    FRAMEBUFFER_INCOMPLETE_ATTACHMENT 8cd6 FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT 8cd7
    FRAMEBUFFER_INCOMPLETE_DIMENSIONS 8cd9 FRAMEBUFFER_UNSUPPORTED 8cdd FRAMEBUFFER_BINDING 8ca6
    RENDERBUFFER_BINDING 8ca7 MAX_RENDERBUFFER_SIZE 84e8 INVALID_FRAMEBUFFER_OPERATION 506 UNPACK_FLIP_Y_WEBGL 9240
    UNPACK_PREMULTIPLY_ALPHA_WEBGL 9241 CONTEXT_LOST_WEBGL 9242 UNPACK_COLORSPACE_CONVERSION_WEBGL 9243
    BROWSER_DEFAULT_WEBGL 9244`;
  const GL2 = `
    READ_BUFFER c02 UNPACK_ROW_LENGTH cf2 UNPACK_SKIP_ROWS cf3 UNPACK_SKIP_PIXELS cf4 PACK_ROW_LENGTH d02
    PACK_SKIP_ROWS d03 PACK_SKIP_PIXELS d04 COLOR 1800 DEPTH 1801 STENCIL 1802 RED 1903 RGB8 8051 RGB10_A2 8059
    TEXTURE_BINDING_3D 806a UNPACK_SKIP_IMAGES 806d UNPACK_IMAGE_HEIGHT 806e TEXTURE_3D 806f TEXTURE_WRAP_R 8072
    MAX_3D_TEXTURE_SIZE 8073 UNSIGNED_INT_2_10_10_10_REV 8368 MAX_ELEMENTS_VERTICES 80e8 MAX_ELEMENTS_INDICES 80e9
    TEXTURE_MIN_LOD 813a TEXTURE_MAX_LOD 813b TEXTURE_BASE_LEVEL 813c TEXTURE_MAX_LEVEL 813d MIN 8007 MAX 8008
    DEPTH_COMPONENT24 81a6 MAX_TEXTURE_LOD_BIAS 84fd TEXTURE_COMPARE_MODE 884c TEXTURE_COMPARE_FUNC 884d
    CURRENT_QUERY 8865 QUERY_RESULT 8866 QUERY_RESULT_AVAILABLE 8867 STREAM_READ 88e1 STREAM_COPY 88e2 STATIC_READ 88e5
    STATIC_COPY 88e6 DYNAMIC_READ 88e9 DYNAMIC_COPY 88ea MAX_DRAW_BUFFERS 8824 DRAW_BUFFER0 8825 DRAW_BUFFER1 8826
    DRAW_BUFFER2 8827 DRAW_BUFFER3 8828 DRAW_BUFFER4 8829 DRAW_BUFFER5 882a DRAW_BUFFER6 882b DRAW_BUFFER7 882c
    DRAW_BUFFER8 882d DRAW_BUFFER9 882e DRAW_BUFFER10 882f DRAW_BUFFER11 8830 DRAW_BUFFER12 8831 DRAW_BUFFER13 8832
    DRAW_BUFFER14 8833 DRAW_BUFFER15 8834 MAX_FRAGMENT_UNIFORM_COMPONENTS 8b49 MAX_VERTEX_UNIFORM_COMPONENTS 8b4a
    SAMPLER_3D 8b5f SAMPLER_2D_SHADOW 8b62 FRAGMENT_SHADER_DERIVATIVE_HINT 8b8b PIXEL_PACK_BUFFER 88eb
    PIXEL_UNPACK_BUFFER 88ec PIXEL_PACK_BUFFER_BINDING 88ed PIXEL_UNPACK_BUFFER_BINDING 88ef SRGB 8c40 SRGB8 8c41
    SRGB8_ALPHA8 8c43 COMPARE_REF_TO_TEXTURE 884e RGBA32F 8814 RGB32F 8815 RGBA16F 881a RGB16F 881b
    VERTEX_ATTRIB_ARRAY_INTEGER 88fd MAX_ARRAY_TEXTURE_LAYERS 88ff MIN_PROGRAM_TEXEL_OFFSET 8904
    MAX_PROGRAM_TEXEL_OFFSET 8905 MAX_VARYING_COMPONENTS 8b4b TEXTURE_2D_ARRAY 8c1a TEXTURE_BINDING_2D_ARRAY 8c1d
    R11F_G11F_B10F 8c3a UNSIGNED_INT_10F_11F_11F_REV 8c3b RGB9_E5 8c3d UNSIGNED_INT_5_9_9_9_REV 8c3e
    TRANSFORM_FEEDBACK_BUFFER_MODE 8c7f MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS 8c80
    TRANSFORM_FEEDBACK_VARYINGS 8c83 TRANSFORM_FEEDBACK_BUFFER_START 8c84 TRANSFORM_FEEDBACK_BUFFER_SIZE 8c85
    TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN 8c88 RASTERIZER_DISCARD 8c89
    MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS 8c8a MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS 8c8b
    INTERLEAVED_ATTRIBS 8c8c SEPARATE_ATTRIBS 8c8d TRANSFORM_FEEDBACK_BUFFER 8c8e
    TRANSFORM_FEEDBACK_BUFFER_BINDING 8c8f RGBA32UI 8d70 RGB32UI 8d71 RGBA16UI 8d76 RGB16UI 8d77 RGBA8UI 8d7c
    RGB8UI 8d7d RGBA32I 8d82 RGB32I 8d83 RGBA16I 8d88 RGB16I 8d89 RGBA8I 8d8e RGB8I 8d8f RED_INTEGER 8d94
    RGB_INTEGER 8d98 RGBA_INTEGER 8d99 SAMPLER_2D_ARRAY 8dc1 SAMPLER_2D_ARRAY_SHADOW 8dc4 SAMPLER_CUBE_SHADOW 8dc5
    UNSIGNED_INT_VEC2 8dc6 UNSIGNED_INT_VEC3 8dc7 UNSIGNED_INT_VEC4 8dc8 INT_SAMPLER_2D 8dca INT_SAMPLER_3D 8dcb
    INT_SAMPLER_CUBE 8dcc INT_SAMPLER_2D_ARRAY 8dcf UNSIGNED_INT_SAMPLER_2D 8dd2 UNSIGNED_INT_SAMPLER_3D 8dd3
    UNSIGNED_INT_SAMPLER_CUBE 8dd4 UNSIGNED_INT_SAMPLER_2D_ARRAY 8dd7 DEPTH_COMPONENT32F 8cac DEPTH32F_STENCIL8 8cad
    FLOAT_32_UNSIGNED_INT_24_8_REV 8dad FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING 8210
    FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE 8211 FRAMEBUFFER_ATTACHMENT_RED_SIZE 8212
    FRAMEBUFFER_ATTACHMENT_GREEN_SIZE 8213 FRAMEBUFFER_ATTACHMENT_BLUE_SIZE 8214 FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE 8215
    FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE 8216 FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE 8217 FRAMEBUFFER_DEFAULT 8218
    UNSIGNED_INT_24_8 84fa DEPTH24_STENCIL8 88f0 UNSIGNED_NORMALIZED 8c17 DRAW_FRAMEBUFFER_BINDING 8ca6
    READ_FRAMEBUFFER 8ca8 DRAW_FRAMEBUFFER 8ca9 READ_FRAMEBUFFER_BINDING 8caa RENDERBUFFER_SAMPLES 8cab
    FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER 8cd4 MAX_COLOR_ATTACHMENTS 8cdf COLOR_ATTACHMENT1 8ce1 COLOR_ATTACHMENT2 8ce2
    COLOR_ATTACHMENT3 8ce3 COLOR_ATTACHMENT4 8ce4 COLOR_ATTACHMENT5 8ce5 COLOR_ATTACHMENT6 8ce6 COLOR_ATTACHMENT7 8ce7
    COLOR_ATTACHMENT8 8ce8 COLOR_ATTACHMENT9 8ce9 COLOR_ATTACHMENT10 8cea COLOR_ATTACHMENT11 8ceb
    COLOR_ATTACHMENT12 8cec COLOR_ATTACHMENT13 8ced COLOR_ATTACHMENT14 8cee COLOR_ATTACHMENT15 8cef
    FRAMEBUFFER_INCOMPLETE_MULTISAMPLE 8d56 MAX_SAMPLES 8d57 HALF_FLOAT 140b RG 8227 RG_INTEGER 8228 R8 8229 RG8 822b
    R16F 822d R32F 822e RG16F 822f RG32F 8230 R8I 8231 R8UI 8232 R16I 8233 R16UI 8234 R32I 8235 R32UI 8236 RG8I 8237
    RG8UI 8238 RG16I 8239 RG16UI 823a RG32I 823b RG32UI 823c VERTEX_ARRAY_BINDING 85b5 R8_SNORM 8f94 RG8_SNORM 8f95
    RGB8_SNORM 8f96 RGBA8_SNORM 8f97 SIGNED_NORMALIZED 8f9c COPY_READ_BUFFER 8f36 COPY_WRITE_BUFFER 8f37
    COPY_READ_BUFFER_BINDING 8f36 COPY_WRITE_BUFFER_BINDING 8f37 UNIFORM_BUFFER 8a11 UNIFORM_BUFFER_BINDING 8a28
    UNIFORM_BUFFER_START 8a29 UNIFORM_BUFFER_SIZE 8a2a MAX_VERTEX_UNIFORM_BLOCKS 8a2b MAX_FRAGMENT_UNIFORM_BLOCKS 8a2d
    MAX_COMBINED_UNIFORM_BLOCKS 8a2e MAX_UNIFORM_BUFFER_BINDINGS 8a2f MAX_UNIFORM_BLOCK_SIZE 8a30
    MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS 8a31 MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS 8a33
    UNIFORM_BUFFER_OFFSET_ALIGNMENT 8a34 ACTIVE_UNIFORM_BLOCKS 8a36 UNIFORM_TYPE 8a37 UNIFORM_SIZE 8a38
    UNIFORM_BLOCK_INDEX 8a3a UNIFORM_OFFSET 8a3b UNIFORM_ARRAY_STRIDE 8a3c UNIFORM_MATRIX_STRIDE 8a3d
    UNIFORM_IS_ROW_MAJOR 8a3e UNIFORM_BLOCK_BINDING 8a3f UNIFORM_BLOCK_DATA_SIZE 8a40
    UNIFORM_BLOCK_ACTIVE_UNIFORMS 8a42 UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES 8a43
    UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER 8a44 UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER 8a46
    INVALID_INDEX ffffffff MAX_VERTEX_OUTPUT_COMPONENTS 9122 MAX_FRAGMENT_INPUT_COMPONENTS 9125
    MAX_SERVER_WAIT_TIMEOUT 9111 OBJECT_TYPE 9112 SYNC_CONDITION 9113 SYNC_STATUS 9114 SYNC_FLAGS 9115 SYNC_FENCE 9116
    SYNC_GPU_COMMANDS_COMPLETE 9117 UNSIGNALED 9118 SIGNALED 9119 ALREADY_SIGNALED 911a TIMEOUT_EXPIRED 911b
    CONDITION_SATISFIED 911c WAIT_FAILED 911d SYNC_FLUSH_COMMANDS_BIT 1 VERTEX_ATTRIB_ARRAY_DIVISOR 88fe
    ANY_SAMPLES_PASSED 8c2f ANY_SAMPLES_PASSED_CONSERVATIVE 8d6a SAMPLER_BINDING 8919 RGB10_A2UI 906f
    INT_2_10_10_10_REV 8d9f TRANSFORM_FEEDBACK 8e22 TRANSFORM_FEEDBACK_PAUSED 8e23 TRANSFORM_FEEDBACK_ACTIVE 8e24
    TRANSFORM_FEEDBACK_BINDING 8e25 TEXTURE_IMMUTABLE_FORMAT 912f MAX_ELEMENT_INDEX 8d6b TEXTURE_IMMUTABLE_LEVELS 82df
    TIMEOUT_IGNORED -1 MAX_CLIENT_WAIT_TIMEOUT_WEBGL 9247`;

  function constants(target, text) {
    const words = text.trim().split(/\s+/);
    for (let i = 0; i < words.length; i += 2) {
      Object.defineProperty(target, words[i], { value: parseInt(words[i + 1], 16), enumerable: true });
    }
    return target;
  }
  const C = constants(constants({}, GL1), GL2);

  // Taken now, because pages may replace the method later.
  const toBase64 = Uint8Array.prototype.toBase64;
  const encode = (bytes) => toBase64.call(bytes);
  const isView = ArrayBuffer.isView;
  const isBuffer = (v) => v instanceof ArrayBuffer || Object.prototype.toString.call(v) === "[object SharedArrayBuffer]";
  // The bytes of a buffer or view; `offset` and `length` count elements.
  function bytesOf(data, offset = 0, length = 0) {
    if (isBuffer(data)) return new Uint8Array(data);
    const size = data.BYTES_PER_ELEMENT ?? 1;
    const from = offset * size;
    const count = length ? length * size : data.byteLength - from;
    if (from < 0 || count < 0 || from + count > data.byteLength) return null;
    return new Uint8Array(data.buffer, data.byteOffset + from, count);
  }

  // ------------------------------------------------------------- objects

  // `_c` is the number of the context, `_id` the object's own.
  class WebGLObject {}
  class WebGLProgram extends WebGLObject {}
  class WebGLShader extends WebGLObject {}
  class WebGLBuffer extends WebGLObject {}
  class WebGLTexture extends WebGLObject {}
  class WebGLFramebuffer extends WebGLObject {}
  class WebGLRenderbuffer extends WebGLObject {}
  class WebGLVertexArrayObject extends WebGLObject {}
  class WebGLQuery extends WebGLObject {}
  class WebGLSampler extends WebGLObject {}
  class WebGLSync extends WebGLObject {}
  class WebGLTransformFeedback extends WebGLObject {}
  class WebGLUniformLocation {}
  class WebGLActiveInfo {
    constructor(name, size, type) {
      this.name = name;
      this.size = size;
      this.type = type;
    }
  }
  class WebGLShaderPrecisionFormat {
    constructor(rangeMin, rangeMax, precision) {
      this.rangeMin = rangeMin;
      this.rangeMax = rangeMax;
      this.precision = precision;
    }
  }
  class WebGLContextEvent extends Event {
    constructor(type, init = {}) {
      super(type, init);
      this.statusMessage = String(init.statusMessage ?? "");
    }
  }

  // The kinds `glCreate` and `glDelete` know.
  const PROGRAM = 0;
  const BUFFER = 1;
  const TEXTURE = 2;
  const FRAMEBUFFER = 3;
  const RENDERBUFFER = 4;
  const VERTEX_ARRAY = 5;
  const CLASSES = [WebGLProgram, WebGLBuffer, WebGLTexture, WebGLFramebuffer, WebGLRenderbuffer, WebGLVertexArrayObject];

  // --------------------------------------------------------- parameters

  const set = (...names) => new Set(names.map((name) => C[name]));
  const BOOLEANS = set(
    "BLEND", "CULL_FACE", "DEPTH_TEST", "DITHER", "POLYGON_OFFSET_FILL", "SAMPLE_ALPHA_TO_COVERAGE", "SAMPLE_COVERAGE",
    "SCISSOR_TEST", "STENCIL_TEST", "RASTERIZER_DISCARD", "DEPTH_WRITEMASK",
  );
  const FLOAT_LISTS = set("DEPTH_RANGE", "COLOR_CLEAR_VALUE", "BLEND_COLOR", "ALIASED_POINT_SIZE_RANGE", "ALIASED_LINE_WIDTH_RANGE");
  const INT_LISTS = set("VIEWPORT", "SCISSOR_BOX", "MAX_VIEWPORT_DIMS");
  const BINDINGS = new Map([
    [C.CURRENT_PROGRAM, PROGRAM],
    [C.ARRAY_BUFFER_BINDING, BUFFER],
    [C.ELEMENT_ARRAY_BUFFER_BINDING, BUFFER],
    [C.TEXTURE_BINDING_2D, TEXTURE],
    [C.TEXTURE_BINDING_CUBE_MAP, TEXTURE],
    [C.FRAMEBUFFER_BINDING, FRAMEBUFFER],
    [C.READ_FRAMEBUFFER_BINDING, FRAMEBUFFER],
    [C.RENDERBUFFER_BINDING, RENDERBUFFER],
    [C.VERTEX_ARRAY_BINDING, VERTEX_ARRAY],
  ]);
  // Settings without effect here, so they always have their first value.
  const FIXED_1 = {
    VENDOR: "Headless Chicken",
    RENDERER: "Headless Chicken software renderer",
    STENCIL_FUNC: C.ALWAYS, STENCIL_BACK_FUNC: C.ALWAYS, STENCIL_REF: 0, STENCIL_BACK_REF: 0, STENCIL_CLEAR_VALUE: 0,
    STENCIL_VALUE_MASK: 0xffffffff, STENCIL_BACK_VALUE_MASK: 0xffffffff, STENCIL_WRITEMASK: 0xffffffff, STENCIL_BACK_WRITEMASK: 0xffffffff,
    STENCIL_FAIL: C.KEEP, STENCIL_PASS_DEPTH_FAIL: C.KEEP, STENCIL_PASS_DEPTH_PASS: C.KEEP,
    STENCIL_BACK_FAIL: C.KEEP, STENCIL_BACK_PASS_DEPTH_FAIL: C.KEEP, STENCIL_BACK_PASS_DEPTH_PASS: C.KEEP,
    SAMPLE_COVERAGE_VALUE: 1, SAMPLE_COVERAGE_INVERT: false, GENERATE_MIPMAP_HINT: C.DONT_CARE,
  };
  const FIXED_2 = {
    MAX_SAMPLES: 4, MAX_3D_TEXTURE_SIZE: 256, MAX_ARRAY_TEXTURE_LAYERS: 256, MAX_TEXTURE_LOD_BIAS: 2,
    MAX_ELEMENT_INDEX: 0xfffffffe, MAX_ELEMENTS_VERTICES: 1 << 20, MAX_ELEMENTS_INDICES: 1 << 20,
    MAX_VERTEX_OUTPUT_COMPONENTS: 64, MAX_FRAGMENT_INPUT_COMPONENTS: 60, MIN_PROGRAM_TEXEL_OFFSET: -8, MAX_PROGRAM_TEXEL_OFFSET: 7,
    MAX_UNIFORM_BUFFER_BINDINGS: 24, MAX_UNIFORM_BLOCK_SIZE: 16384, UNIFORM_BUFFER_OFFSET_ALIGNMENT: 256,
    MAX_VERTEX_UNIFORM_BLOCKS: 12, MAX_FRAGMENT_UNIFORM_BLOCKS: 12, MAX_COMBINED_UNIFORM_BLOCKS: 24,
    MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS: 4096, MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS: 4096,
    MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS: 4, MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS: 4,
    MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS: 64, MAX_SERVER_WAIT_TIMEOUT: 0, MAX_CLIENT_WAIT_TIMEOUT_WEBGL: 0,
    TRANSFORM_FEEDBACK_ACTIVE: false, TRANSFORM_FEEDBACK_PAUSED: false, FRAGMENT_SHADER_DERIVATIVE_HINT: C.DONT_CARE,
    READ_BUFFER: C.BACK, DRAW_BUFFER0: C.BACK,
    COPY_READ_BUFFER_BINDING: null, COPY_WRITE_BUFFER_BINDING: null, PIXEL_PACK_BUFFER_BINDING: null,
    PIXEL_UNPACK_BUFFER_BINDING: null, UNIFORM_BUFFER_BINDING: null, TRANSFORM_FEEDBACK_BUFFER_BINDING: null,
    TRANSFORM_FEEDBACK_BINDING: null, SAMPLER_BINDING: null, TEXTURE_BINDING_3D: null, TEXTURE_BINDING_2D_ARRAY: null,
  };
  const byNumber = (fixed) => new Map(Object.entries(fixed).map(([name, value]) => [C[name], value]));
  const FIXED = [byNumber(FIXED_1), byNumber(FIXED_2)];

  // Settings of `pixelStorei` and what they start with.
  const PIXEL_STORE = [
    { PACK_ALIGNMENT: 4, UNPACK_ALIGNMENT: 4, UNPACK_FLIP_Y_WEBGL: false, UNPACK_PREMULTIPLY_ALPHA_WEBGL: false, UNPACK_COLORSPACE_CONVERSION_WEBGL: C.BROWSER_DEFAULT_WEBGL },
    {
      PACK_ROW_LENGTH: 0, PACK_SKIP_PIXELS: 0, PACK_SKIP_ROWS: 0,
      UNPACK_ROW_LENGTH: 0, UNPACK_IMAGE_HEIGHT: 0, UNPACK_SKIP_PIXELS: 0, UNPACK_SKIP_ROWS: 0, UNPACK_SKIP_IMAGES: 0,
    },
  ];

  // What `getUniform` returns for types with several numbers.
  const VECTORS = {
    FLOAT_VEC2: Float32Array, FLOAT_VEC3: Float32Array, FLOAT_VEC4: Float32Array,
    FLOAT_MAT2: Float32Array, FLOAT_MAT3: Float32Array, FLOAT_MAT4: Float32Array,
    FLOAT_MAT2x3: Float32Array, FLOAT_MAT2x4: Float32Array, FLOAT_MAT3x2: Float32Array,
    FLOAT_MAT3x4: Float32Array, FLOAT_MAT4x2: Float32Array, FLOAT_MAT4x3: Float32Array,
    INT_VEC2: Int32Array, INT_VEC3: Int32Array, INT_VEC4: Int32Array,
    UNSIGNED_INT_VEC2: Uint32Array, UNSIGNED_INT_VEC3: Uint32Array, UNSIGNED_INT_VEC4: Uint32Array,
  };
  const VECTOR_TYPES = byNumber(VECTORS);
  const BOOL_VECTORS = set("BOOL_VEC2", "BOOL_VEC3", "BOOL_VEC4");

  // ------------------------------------------------------------ textures

  const HALF_FLOAT_OES = 0x8d61;
  const CHANNELS = byNumber({ RGBA: 4, RGB: 3, LUMINANCE_ALPHA: 2, RG: 2, LUMINANCE: 1, ALPHA: 1, RED: 1 });
  const CHANNEL_BYTES = byNumber({ UNSIGNED_BYTE: 1, FLOAT: 4, HALF_FLOAT: 2 }).set(HALF_FLOAT_OES, 2);
  // Bytes of a pixel, 0 if the format or type is not known.
  const pixelBytes = (format, type) => {
    const channels = CHANNELS.get(format) ?? 0;
    const packed = type === C.UNSIGNED_SHORT_5_6_5 || type === C.UNSIGNED_SHORT_4_4_4_4 || type === C.UNSIGNED_SHORT_5_5_5_1;
    return packed ? 2 : channels * (CHANNEL_BYTES.get(type) ?? 0);
  };
  // Format and type to make an empty image of a sized format with.
  const SIZED = byNumber({
    RGBA8: ["RGBA", "UNSIGNED_BYTE"], SRGB8_ALPHA8: ["RGBA", "UNSIGNED_BYTE"], RGB8: ["RGB", "UNSIGNED_BYTE"],
    SRGB8: ["RGB", "UNSIGNED_BYTE"], RG8: ["RG", "UNSIGNED_BYTE"], R8: ["RED", "UNSIGNED_BYTE"],
    RGBA4: ["RGBA", "UNSIGNED_BYTE"], RGB5_A1: ["RGBA", "UNSIGNED_BYTE"], RGB565: ["RGB", "UNSIGNED_BYTE"],
    RGB10_A2: ["RGBA", "UNSIGNED_BYTE"], RGBA16F: ["RGBA", "HALF_FLOAT"], RGB16F: ["RGB", "HALF_FLOAT"],
    RG16F: ["RG", "HALF_FLOAT"], R16F: ["RED", "HALF_FLOAT"], RGBA32F: ["RGBA", "FLOAT"], RGB32F: ["RGB", "FLOAT"],
    RG32F: ["RG", "FLOAT"], R32F: ["RED", "FLOAT"], R11F_G11F_B10F: ["RGB", "HALF_FLOAT"], RGB9_E5: ["RGB", "HALF_FLOAT"],
  });
  const VOLUMES = set("TEXTURE_3D", "TEXTURE_2D_ARRAY");

  // ------------------------------------------------------------- context

  const making = Symbol("making");

  class Base {
    constructor(key, canvas, attributes, version) {
      if (key !== making) throw new TypeError("Illegal constructor");
      const hide = (name, value) => Object.defineProperty(this, name, { value, writable: true });
      hide("canvas", canvas);
      hide("drawingBufferColorSpace", "srgb");
      hide("unpackColorSpace", "srgb");
      hide("_version", version);
      hide("_attributes", {
        alpha: attributes.alpha !== false,
        antialias: false,
        depth: attributes.depth !== false,
        desynchronized: false,
        failIfMajorPerformanceCaveat: false,
        powerPreference: String(attributes.powerPreference ?? "default"),
        premultipliedAlpha: attributes.premultipliedAlpha !== false,
        preserveDrawingBuffer: !!attributes.preserveDrawingBuffer,
        stencil: false,
        xrCompatible: false,
      });
      for (const name of ["_id", "_error", "_lost", "_objects", "_program", "_width", "_height", "_store", "_extensions"]) hide(name);
      this._extensions = {};
      this._start();
    }
    // Makes the native context.
    _start() {
      const { alpha, depth, premultipliedAlpha } = this._attributes;
      [this._width, this._height] = this._size();
      const flags = (alpha ? 1 : 0) | (depth ? 2 : 0) | (premultipliedAlpha ? 4 : 0) | (this._version > 1 ? 8 : 0);
      this._id = F.glNew(this._width, this._height, flags);
      this._error = 0;
      this._lost = !this._id;
      this._objects = CLASSES.map(() => new Map());
      this._program = null;
      this._store = new Map(byNumber(PIXEL_STORE[0]));
      if (this._version > 1) for (const [k, v] of byNumber(PIXEL_STORE[1])) this._store.set(k, v);
    }
    _size() {
      const side = (v, usual) => Math.min(Math.max((v ?? usual) >>> 0, 1), 4096);
      return [side(this.canvas?.width, 300), side(this.canvas?.height, 150)];
    }
    // Follows a change of the canvas's size, which also clears it.
    _sync() {
      const [width, height] = this._size();
      if (width !== this._width || height !== this._height) {
        this._width = width;
        this._height = height;
        F.glResize(this._id, width, height);
      }
    }
    _fail(code) {
      this._error ||= code;
    }
    _call(name, ...numbers) {
      F.glCall(this._id, name, numbers);
    }
    // The number of an object of this context, 0 for null and -1, with an
    // error, for one that can't be used here.
    _of(object, type) {
      if (object === null || object === undefined) return 0;
      if (!(object instanceof type)) throw new TypeError(`parameter is not of type '${type.name}'`);
      if (object._c === this._id && !object._gone) return object._id;
      this._fail(C.INVALID_OPERATION);
      return -1;
    }
    _create(kind) {
      const id = this._lost ? 0 : F.glCreate(this._id, kind);
      if (!id) return null;
      const object = new (CLASSES[kind] ?? WebGLShader)();
      Object.defineProperties(object, { _c: { value: this._id }, _id: { value: id }, _gone: { value: false, writable: true } });
      this._objects[kind]?.set(id, object);
      return object;
    }
    _delete(kind, type, object) {
      if (!object || object._gone) return;
      const id = this._of(object, type);
      if (id <= 0) return;
      F.glDelete(this._id, kind, id);
      object._gone = true;
      // A program can still be the current one.
      if (kind !== PROGRAM) this._objects[kind]?.delete(id);
    }
    _is(object, type) {
      return object instanceof type && object._c === this._id && !object._gone && !this._lost;
    }
    _bound(name) {
      return this._objects[BINDINGS.get(name)].get(F.glParameter(this._id, name)?.[0]) ?? null;
    }
    // Tells the page that the context is gone.
    _loseNow() {
      if (this._lost) return;
      this._lost = true;
      setTimeout(() => {
        const event = new WebGLContextEvent("webglcontextlost", { cancelable: true });
        this.canvas?.dispatchEvent?.(event);
      }, 0);
    }
    _draw(numbers) {
      if (this._lost) return;
      this._sync();
      if (!F.glDraw(this._id, numbers)) this._loseNow();
    }

    get drawingBufferWidth() {
      this._sync();
      return this._width;
    }
    get drawingBufferHeight() {
      this._sync();
      return this._height;
    }
    get drawingBufferFormat() {
      return this._attributes.alpha ? C.RGBA8 : C.RGB8;
    }
    getContextAttributes() {
      return this._lost ? null : { ...this._attributes };
    }
    isContextLost() {
      return this._lost;
    }
    getError() {
      const error = this._error || F.glError(this._id);
      this._error = 0;
      return error;
    }
    finish() {}
    flush() {}
    hint() {}
    sampleCoverage() {}
    clearStencil() {}
    stencilFunc() {}
    stencilFuncSeparate() {}
    stencilMask() {}
    stencilMaskSeparate() {}
    stencilOp() {}
    stencilOpSeparate() {}

    // ---- extensions

    getSupportedExtensions() {
      return this._lost ? null : Object.keys(EXTENSIONS[this._version - 1]);
    }
    getExtension(name) {
      if (this._lost) return null;
      const all = EXTENSIONS[this._version - 1];
      const key = Object.keys(all).find((k) => k.toLowerCase() === String(name).toLowerCase());
      return key ? (this._extensions[key] ??= all[key](this)) : null;
    }

    // ---- settings

    enable(what) {
      this._call("enable", what >>> 0, 1);
    }
    disable(what) {
      this._call("enable", what >>> 0, 0);
    }
    isEnabled(what) {
      return F.glEnabled(this._id, what >>> 0);
    }
    blendFunc(source, target) {
      this._call("blendFunc", source >>> 0, target >>> 0, source >>> 0, target >>> 0);
    }
    blendEquation(mode) {
      this._call("blendEquation", mode >>> 0, mode >>> 0);
    }
    clear(mask) {
      this._sync();
      this._call("clear", mask >>> 0);
    }
    pixelStorei(name, value) {
      const old = this._store.get(name >>> 0);
      if (old === undefined) return this._fail(C.INVALID_ENUM);
      const isAlignment = name === C.PACK_ALIGNMENT || name === C.UNPACK_ALIGNMENT;
      if (typeof old !== "boolean" && (isAlignment ? ![1, 2, 4, 8].includes(value | 0) : (value | 0) < 0)) return this._fail(C.INVALID_VALUE);
      this._store.set(name >>> 0, typeof old === "boolean" ? !!value : value | 0);
    }
    getParameter(name) {
      name >>>= 0;
      if (this._lost) return null;
      if (name === C.VERSION) return this._version > 1 ? "WebGL 2.0 (Headless Chicken)" : "WebGL 1.0 (Headless Chicken)";
      if (name === C.SHADING_LANGUAGE_VERSION) return this._version > 1 ? "WebGL GLSL ES 3.00 (Headless Chicken)" : "WebGL GLSL ES 1.0 (Headless Chicken)";
      if (name === C.COMPRESSED_TEXTURE_FORMATS) return new Uint32Array(0);
      if (name === 0x9245 || name === 0x9246) name = name === 0x9245 ? C.VENDOR : C.RENDERER;
      for (const fixed of FIXED.slice(0, this._version)) if (fixed.has(name)) return fixed.get(name);
      if (this._store.has(name)) return this._store.get(name);
      if (BINDINGS.has(name)) return this._bound(name);
      const values = F.glParameter(this._id, name);
      if (!values) {
        this._fail(C.INVALID_ENUM);
        return null;
      }
      if (BOOLEANS.has(name)) return values[0] !== 0;
      if (name === C.COLOR_WRITEMASK) return values.map((v) => v !== 0);
      if (FLOAT_LISTS.has(name)) return new Float32Array(values);
      if (INT_LISTS.has(name)) return new Int32Array(values);
      return values[0];
    }
    getShaderPrecisionFormat(shader, type) {
      if (type >= C.LOW_FLOAT && type <= C.HIGH_FLOAT) return new WebGLShaderPrecisionFormat(127, 127, 23);
      if (type >= C.LOW_INT && type <= C.HIGH_INT) return new WebGLShaderPrecisionFormat(31, 30, 0);
      this._fail(C.INVALID_ENUM);
      return null;
    }

    // ---- shaders and programs

    createShader(type) {
      type >>>= 0;
      if (type === C.VERTEX_SHADER || type === C.FRAGMENT_SHADER) {
        const shader = this._create(type);
        if (shader) Object.defineProperties(shader, { _type: { value: type }, _source: { value: "", writable: true } });
        return shader;
      }
      this._fail(C.INVALID_ENUM);
      return null;
    }
    deleteShader(shader) {
      if (shader) this._delete(shader._type, WebGLShader, shader);
    }
    isShader(shader) {
      return this._is(shader, WebGLShader);
    }
    shaderSource(shader, source) {
      const id = this._of(shader, WebGLShader);
      if (id <= 0) return;
      shader._source = String(source);
      F.glShaderSource(this._id, id, shader._source.toWellFormed());
    }
    getShaderSource(shader) {
      return this._of(shader, WebGLShader) > 0 ? shader._source : null;
    }
    compileShader(shader) {
      const id = this._of(shader, WebGLShader);
      if (id > 0) this._call("compileShader", id);
    }
    getShaderParameter(shader, name) {
      const id = this._of(shader, WebGLShader);
      if (id <= 0) return null;
      if (name === C.SHADER_TYPE) return shader._type;
      if (name === C.DELETE_STATUS) return shader._gone;
      if (name === C.COMPILE_STATUS) return F.glOk(this._id, false, id);
      this._fail(C.INVALID_ENUM);
      return null;
    }
    getShaderInfoLog(shader) {
      const id = this._of(shader, WebGLShader);
      return id > 0 ? F.glLog(this._id, false, id) : null;
    }
    createProgram() {
      const program = this._create(PROGRAM);
      if (program) {
        Object.defineProperties(program, {
          _shaders: { value: [], writable: true },
          // Counts links: locations belong to one of them.
          _links: { value: 0, writable: true },
          _active: { value: null, writable: true },
          _valid: { value: false, writable: true },
        });
      }
      return program;
    }
    deleteProgram(program) {
      this._delete(PROGRAM, WebGLProgram, program);
    }
    isProgram(program) {
      return this._is(program, WebGLProgram);
    }
    attachShader(program, shader) {
      const [p, s] = [this._of(program, WebGLProgram), this._of(shader, WebGLShader)];
      if (p <= 0 || s <= 0) return;
      if (program._shaders.some((other) => other._type === shader._type)) return this._fail(C.INVALID_OPERATION);
      program._shaders.push(shader);
      this._call("attachShader", p, s);
    }
    detachShader(program, shader) {
      const p = this._of(program, WebGLProgram);
      if (p <= 0 || !shader) return;
      if (!program._shaders.includes(shader)) return this._fail(C.INVALID_OPERATION);
      program._shaders = program._shaders.filter((other) => other !== shader);
      this._call("detachShader", p, shader._id);
    }
    getAttachedShaders(program) {
      return this._of(program, WebGLProgram) > 0 ? [...program._shaders] : null;
    }
    bindAttribLocation(program, index, name) {
      const p = this._of(program, WebGLProgram);
      if (p > 0) F.glBindAttrib(this._id, p, index >>> 0, String(name));
    }
    linkProgram(program) {
      const p = this._of(program, WebGLProgram);
      if (p <= 0) return;
      program._links++;
      program._active = null;
      this._call("linkProgram", p);
    }
    validateProgram(program) {
      const p = this._of(program, WebGLProgram);
      if (p > 0) program._valid = F.glOk(this._id, true, p);
    }
    useProgram(program) {
      const p = this._of(program, WebGLProgram);
      if (p < 0) return;
      if (p && !F.glOk(this._id, true, p)) return this._fail(C.INVALID_OPERATION);
      this._program = program ?? null;
      this._call("useProgram", p);
    }
    getProgramInfoLog(program) {
      const p = this._of(program, WebGLProgram);
      return p > 0 ? F.glLog(this._id, true, p) : null;
    }
    getProgramParameter(program, name) {
      const p = this._of(program, WebGLProgram);
      if (p <= 0) return null;
      switch (name) {
        case C.DELETE_STATUS:
          return program._gone;
        case C.LINK_STATUS:
          return F.glOk(this._id, true, p);
        case C.VALIDATE_STATUS:
          return program._valid;
        case C.ATTACHED_SHADERS:
          return program._shaders.length;
        case C.ACTIVE_ATTRIBUTES:
          return this._active(program, false).length;
        case C.ACTIVE_UNIFORMS:
          return this._active(program, true).length;
      }
      if (this._version > 1) {
        if (name === C.ACTIVE_UNIFORM_BLOCKS || name === C.TRANSFORM_FEEDBACK_VARYINGS) return 0;
        if (name === C.TRANSFORM_FEEDBACK_BUFFER_MODE) return C.INTERLEAVED_ATTRIBS;
      }
      this._fail(C.INVALID_ENUM);
      return null;
    }
    _active(program, uniforms) {
      if (!program._active) {
        program._active = [false, true].map((which) => {
          const flat = F.glActive(this._id, which, program._id);
          const list = [];
          for (let i = 0; i < flat.length; i += 3) list.push(new WebGLActiveInfo(flat[i], +flat[i + 1], +flat[i + 2]));
          return list;
        });
      }
      return program._active[uniforms ? 1 : 0];
    }
    _activeAt(program, index, uniforms) {
      if (this._of(program, WebGLProgram) <= 0) return null;
      const info = this._active(program, uniforms)[index >>> 0];
      if (!info) this._fail(C.INVALID_VALUE);
      return info ? new WebGLActiveInfo(info.name, info.size, info.type) : null;
    }
    getActiveAttrib(program, index) {
      return this._activeAt(program, index, false);
    }
    getActiveUniform(program, index) {
      return this._activeAt(program, index, true);
    }
    _linked(program) {
      const p = this._of(program, WebGLProgram);
      if (p > 0 && F.glOk(this._id, true, p)) return p;
      if (p > 0) this._fail(C.INVALID_OPERATION);
      return 0;
    }
    getAttribLocation(program, name) {
      const p = this._linked(program);
      return p ? F.glLocation(this._id, false, p, String(name)) : -1;
    }
    getUniformLocation(program, name) {
      const p = this._linked(program);
      const at = p ? F.glLocation(this._id, true, p, String(name)) : -1;
      if (at < 0) return null;
      const location = new WebGLUniformLocation();
      Object.defineProperties(location, { _program: { value: program }, _link: { value: program._links }, _at: { value: at } });
      return location;
    }
    // Where a location points to, -1 for none.
    _at(location, program = this._program) {
      if (location === null || location === undefined) return -1;
      if (!(location instanceof WebGLUniformLocation)) throw new TypeError("parameter is not of type 'WebGLUniformLocation'");
      if (location._program === program && location._link === program._links && program._c === this._id) return location._at;
      this._fail(C.INVALID_OPERATION);
      return -1;
    }
    getUniform(program, location) {
      const p = this._linked(program);
      const at = p ? this._at(location, program) : -1;
      const found = at < 0 ? null : F.glGetUniform(this._id, p, at);
      if (!found) return null;
      const [type, ...values] = found;
      if (VECTOR_TYPES.has(type)) return new (VECTOR_TYPES.get(type))(values);
      if (BOOL_VECTORS.has(type)) return values.map((v) => v !== 0);
      return type === C.BOOL ? values[0] !== 0 : values[0];
    }
    _uniform(location, kind, size, values) {
      const at = this._at(location);
      if (at >= 0) F.glUniform(this._id, at, kind, size, values);
    }

    // ---- buffers and attributes

    createBuffer() {
      return this._create(BUFFER);
    }
    deleteBuffer(buffer) {
      this._delete(BUFFER, WebGLBuffer, buffer);
    }
    isBuffer(buffer) {
      return this._is(buffer, WebGLBuffer);
    }
    bindBuffer(target, buffer) {
      const id = this._of(buffer, WebGLBuffer);
      if (id >= 0) this._call("bindBuffer", target >>> 0, id);
    }
    bufferData(target, data, usage, offset = 0, length = 0) {
      target >>>= 0;
      if (data === null || data === undefined) return this._fail(C.INVALID_VALUE);
      if (isView(data) || isBuffer(data)) {
        const bytes = bytesOf(data, offset, length);
        if (!bytes) return this._fail(C.INVALID_VALUE);
        F.glBufferData(this._id, target, encode(bytes));
      } else {
        const size = Number(data);
        if (!(size >= 0)) return this._fail(C.INVALID_VALUE);
        this._call("bufferSize", target, Math.floor(size));
      }
      const name = target === C.ARRAY_BUFFER ? C.ARRAY_BUFFER_BINDING : target === C.ELEMENT_ARRAY_BUFFER ? C.ELEMENT_ARRAY_BUFFER_BINDING : 0;
      const buffer = name && this._bound(name);
      if (buffer) Object.defineProperty(buffer, "_usage", { value: usage >>> 0, configurable: true });
    }
    bufferSubData(target, at, data, offset = 0, length = 0) {
      if (!isView(data) && !isBuffer(data)) throw new TypeError("parameter 3 is not of type 'ArrayBuffer'");
      const bytes = bytesOf(data, offset, length);
      if (!bytes || !(at >= 0)) return this._fail(C.INVALID_VALUE);
      F.glBufferSubData(this._id, target >>> 0, Number(at), encode(bytes));
    }
    getBufferParameter(target, name) {
      const size = F.glBufferSize(this._id, target >>> 0);
      if (size < 0) this._fail(C.INVALID_OPERATION);
      else if (name === C.BUFFER_SIZE) return size;
      else if (name === C.BUFFER_USAGE) {
        const binding = target === C.ELEMENT_ARRAY_BUFFER ? C.ELEMENT_ARRAY_BUFFER_BINDING : C.ARRAY_BUFFER_BINDING;
        return this._bound(binding)?._usage ?? C.STATIC_DRAW;
      } else this._fail(C.INVALID_ENUM);
      return null;
    }
    enableVertexAttribArray(index) {
      this._call("enableAttrib", index >>> 0, 1);
    }
    disableVertexAttribArray(index) {
      this._call("enableAttrib", index >>> 0, 0);
    }
    vertexAttribPointer(index, size, type, normalized, stride, offset) {
      this._call("attribPointer", index >>> 0, size | 0, type >>> 0, normalized ? 1 : 0, 0, stride | 0, Number(offset) || 0);
    }
    vertexAttrib1f(index, x) {
      this._call("attrib", index >>> 0, +x, 0, 0, 1);
    }
    vertexAttrib2f(index, x, y) {
      this._call("attrib", index >>> 0, +x, +y, 0, 1);
    }
    vertexAttrib3f(index, x, y, z) {
      this._call("attrib", index >>> 0, +x, +y, +z, 1);
    }
    vertexAttrib4f(index, x, y, z, w) {
      this._call("attrib", index >>> 0, +x, +y, +z, +w);
    }
    getVertexAttrib(index, name) {
      const info = F.glVertexAttrib(this._id, index >>> 0);
      if (!info) {
        this._fail(C.INVALID_VALUE);
        return null;
      }
      const [enabled, buffer, size, type, normalized, stride, , divisor, ...value] = info;
      switch (name) {
        case C.VERTEX_ATTRIB_ARRAY_ENABLED:
          return enabled !== 0;
        case C.VERTEX_ATTRIB_ARRAY_BUFFER_BINDING:
          return this._objects[BUFFER].get(buffer) ?? null;
        case C.VERTEX_ATTRIB_ARRAY_SIZE:
          return size;
        case C.VERTEX_ATTRIB_ARRAY_TYPE:
          return type;
        case C.VERTEX_ATTRIB_ARRAY_NORMALIZED:
          return normalized !== 0;
        case C.VERTEX_ATTRIB_ARRAY_STRIDE:
          return stride;
        case C.VERTEX_ATTRIB_ARRAY_DIVISOR:
          return divisor;
        case C.VERTEX_ATTRIB_ARRAY_INTEGER:
          return false;
        case C.CURRENT_VERTEX_ATTRIB:
          return new Float32Array(value);
      }
      this._fail(C.INVALID_ENUM);
      return null;
    }
    getVertexAttribOffset(index) {
      return F.glVertexAttrib(this._id, index >>> 0)?.[6] ?? 0;
    }
    drawArrays(mode, first, count) {
      this._draw([mode >>> 0, first | 0, count | 0, 1]);
    }
    drawElements(mode, count, type, offset) {
      this._draw([mode >>> 0, 0, count | 0, 1, type >>> 0, Number(offset) || 0]);
    }

    // ---- textures

    createTexture() {
      return this._create(TEXTURE);
    }
    deleteTexture(texture) {
      this._delete(TEXTURE, WebGLTexture, texture);
    }
    isTexture(texture) {
      return this._is(texture, WebGLTexture);
    }
    activeTexture(unit) {
      const n = (unit >>> 0) - C.TEXTURE0;
      if (n < 0) return this._fail(C.INVALID_ENUM);
      this._call("activeTexture", n);
    }
    bindTexture(target, texture) {
      const id = this._of(texture, WebGLTexture);
      if (id < 0 || (this._version > 1 && VOLUMES.has(target))) return;
      this._call("bindTexture", target >>> 0, id);
    }
    texParameteri(target, name, value) {
      if (this._version > 1 && VOLUMES.has(target)) return;
      this._call("texParameter", target >>> 0, name >>> 0, Math.max(value, 0) >>> 0);
    }
    texParameterf(target, name, value) {
      this.texParameteri(target, name, value);
    }
    getTexParameter(target, name) {
      const value = F.glTexParameter(this._id, target >>> 0, name >>> 0);
      if (value === null || value === undefined) this._fail(C.INVALID_ENUM);
      return value ?? null;
    }
    // Prepares rows of a typed array as the pixel store says. The result is
    // [bytes, alignment], or null if the array is too short.
    _rows(bytes, width, height, format, type) {
      const setting = (name) => this._store.get(name) ?? 0;
      const align = setting(C.UNPACK_ALIGNMENT);
      const pixel = pixelBytes(format, type);
      if (!pixel || width <= 0 || height <= 0) return [bytes, align];
      const row = width * pixel;
      const stride = Math.ceil(((setting(C.UNPACK_ROW_LENGTH) || width) * pixel) / align) * align;
      const from = setting(C.UNPACK_SKIP_ROWS) * stride + setting(C.UNPACK_SKIP_PIXELS) * pixel;
      const needed = stride * (height - 1) + row;
      if (bytes.length < from + needed) return null;
      const flip = setting(C.UNPACK_FLIP_Y_WEBGL);
      if (!flip && (height === 1 || stride === Math.ceil(row / align) * align)) return [bytes.subarray(from, from + needed), align];
      const out = new Uint8Array(row * height);
      for (let y = 0; y < height; y++) {
        const start = from + (flip ? height - 1 - y : y) * stride;
        out.set(bytes.subarray(start, start + row), y * row);
      }
      return [out, 1];
    }
    // `at` is the position for `texSubImage2D`, null for `texImage2D`.
    _array(target, level, internal, width, height, format, type, data, offset, at) {
      let bytes = null;
      let align = 1;
      if (data !== null && data !== undefined) {
        bytes = bytesOf(data, offset);
        const rows = bytes && this._rows(bytes, width, height, format, type);
        if (!rows) return this._fail(C.INVALID_OPERATION);
        [bytes, align] = rows;
        if (this._store.get(C.UNPACK_PREMULTIPLY_ALPHA_WEBGL) && format === C.RGBA && type === C.UNSIGNED_BYTE) {
          // `_rows` flipped it already.
          const numbers = [target, level, internal, width, height, format, 0, 1, ...(at ?? [])];
          return F.glTexPicture(this._id, numbers, encode(bytes));
        }
      }
      if (at) {
        if (!bytes) return this._fail(C.INVALID_VALUE);
        F.glTexSubImage(this._id, [target, level, ...at, width, height, format, type, align], encode(bytes));
      } else {
        F.glTexImage(this._id, [target, level, internal, width, height, format, type, align], bytes && encode(bytes));
      }
    }
    _picture(target, level, internal, size, format, type, source, at) {
      if (source === null || typeof source !== "object") throw new TypeError("the source is not an image");
      const own = source.data instanceof Uint8ClampedArray && source.width > 0;
      const picture = own ? source : I.pixelsOf(source);
      // Not loaded, or nothing that can be read.
      if (!picture) return;
      let { width, height, data } = picture;
      if (size && (size[0] !== width || size[1] !== height)) {
        const [w, h] = size;
        if (w > width || h > height || w < 0 || h < 0) return this._fail(C.INVALID_OPERATION);
        const part = new Uint8Array(w * h * 4);
        for (let y = 0; y < h; y++) part.set(data.subarray(y * width * 4, (y * width + w) * 4), y * w * 4);
        [width, height, data] = [w, h, part];
      }
      const flag = (name) => (this._store.get(name) ? 1 : 0);
      // Pixels are bytes here, whatever type the texture should have.
      const kept = type === C.UNSIGNED_BYTE ? internal : format;
      F.glTexPicture(
        this._id,
        [target, level, kept, width, height, format, flag(C.UNPACK_FLIP_Y_WEBGL), flag(C.UNPACK_PREMULTIPLY_ALPHA_WEBGL), ...(at ?? [])],
        encode(bytesOf(data)),
      );
    }
    texImage2D(target, level, internal, ...rest) {
      [target, level, internal] = [target >>> 0, level | 0, internal >>> 0];
      if (rest.length < 3) throw new TypeError("not enough arguments");
      if (rest.length < 6) {
        const [format, type, source] = rest;
        return this._picture(target, level, internal, null, format >>> 0, type >>> 0, source, null);
      }
      const [width, height, border, format, type] = [rest[0] | 0, rest[1] | 0, rest[2] | 0, rest[3] >>> 0, rest[4] >>> 0];
      const source = rest[5];
      if (border) return this._fail(C.INVALID_VALUE);
      if (source === null || source === undefined || isView(source)) {
        return this._array(target, level, internal, width, height, format, type, source, rest[6], null);
      }
      // A number is an offset into a pixel buffer, which are not supported.
      if (typeof source === "number") return this._fail(C.INVALID_OPERATION);
      this._picture(target, level, internal, [width, height], format, type, source, null);
    }
    texSubImage2D(target, level, x, y, ...rest) {
      [target, level] = [target >>> 0, level | 0];
      const at = [x | 0, y | 0];
      if (rest.length < 3) throw new TypeError("not enough arguments");
      if (rest.length < 5) {
        const [format, type, source] = rest;
        return this._picture(target, level, format >>> 0, null, format >>> 0, type >>> 0, source, at);
      }
      const [width, height, format, type] = [rest[0] | 0, rest[1] | 0, rest[2] >>> 0, rest[3] >>> 0];
      const source = rest[4];
      if (source === null || source === undefined) return this._fail(C.INVALID_VALUE);
      if (isView(source)) return this._array(target, level, 0, width, height, format, type, source, rest[5], at);
      if (typeof source === "number") return this._fail(C.INVALID_OPERATION);
      this._picture(target, level, format, [width, height], format, type, source, at);
    }
    copyTexImage2D(target, level, internal, x, y, width, height, border) {
      if (border) return this._fail(C.INVALID_VALUE);
      this._sync();
      this._call("copyTexImage", target >>> 0, level | 0, internal >>> 0, x | 0, y | 0, width | 0, height | 0);
    }
    copyTexSubImage2D(target, level, tx, ty, x, y, width, height) {
      this._sync();
      this._call("copyTexSubImage", target >>> 0, level | 0, tx | 0, ty | 0, x | 0, y | 0, width | 0, height | 0);
    }
    compressedTexImage2D() {
      this._fail(C.INVALID_ENUM);
    }
    compressedTexSubImage2D() {
      this._fail(C.INVALID_ENUM);
    }
    generateMipmap(target) {
      if (this._version > 1 && VOLUMES.has(target)) return;
      this._call("generateMipmap", target >>> 0);
    }

    // ---- framebuffers

    createFramebuffer() {
      const framebuffer = this._create(FRAMEBUFFER);
      // What was attached, by attachment point.
      if (framebuffer) Object.defineProperty(framebuffer, "_points", { value: new Map() });
      return framebuffer;
    }
    deleteFramebuffer(framebuffer) {
      this._delete(FRAMEBUFFER, WebGLFramebuffer, framebuffer);
    }
    isFramebuffer(framebuffer) {
      return this._is(framebuffer, WebGLFramebuffer);
    }
    bindFramebuffer(target, framebuffer) {
      const id = this._of(framebuffer, WebGLFramebuffer);
      if (id >= 0) this._call("bindFramebuffer", target >>> 0, id);
    }
    _target(target) {
      return this._bound(target === C.READ_FRAMEBUFFER ? C.READ_FRAMEBUFFER_BINDING : C.FRAMEBUFFER_BINDING);
    }
    _attach(target, point, object, level = 0, face = 0) {
      const points = this._target(target)?._points;
      if (object) points?.set(point >>> 0, { object, level, face });
      else points?.delete(point >>> 0);
    }
    framebufferTexture2D(target, point, face, texture, level) {
      const id = this._of(texture, WebGLTexture);
      if (id < 0) return;
      this._attach(target, point, texture, level | 0, face === C.TEXTURE_2D ? 0 : face >>> 0);
      this._call("framebufferTexture", target >>> 0, point >>> 0, face >>> 0, id, level | 0);
    }
    framebufferRenderbuffer(target, point, _kind, renderbuffer) {
      const id = this._of(renderbuffer, WebGLRenderbuffer);
      if (id < 0) return;
      this._attach(target, point, renderbuffer);
      this._call("framebufferRenderbuffer", target >>> 0, point >>> 0, id);
    }
    checkFramebufferStatus(target) {
      return this._lost ? C.FRAMEBUFFER_UNSUPPORTED : F.glFramebufferStatus(this._id, target >>> 0);
    }
    getFramebufferAttachmentParameter(target, point, name) {
      const framebuffer = this._target(target);
      if (!framebuffer && this._version < 2) {
        this._fail(C.INVALID_OPERATION);
        return null;
      }
      const { object, level, face } = framebuffer?._points.get(point >>> 0) ?? {};
      const depth = point === C.DEPTH_ATTACHMENT || point === C.DEPTH;
      switch (name) {
        case C.FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE:
          if (!framebuffer) return C.FRAMEBUFFER_DEFAULT;
          return !object ? C.NONE : object instanceof WebGLTexture ? C.TEXTURE : C.RENDERBUFFER;
        case C.FRAMEBUFFER_ATTACHMENT_OBJECT_NAME:
          return object ?? null;
        case C.FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL:
          return level ?? 0;
        case C.FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE:
          return face ?? 0;
        case C.FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING:
          return C.LINEAR;
        case C.FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE:
          return C.UNSIGNED_NORMALIZED;
        case C.FRAMEBUFFER_ATTACHMENT_RED_SIZE:
        case C.FRAMEBUFFER_ATTACHMENT_GREEN_SIZE:
        case C.FRAMEBUFFER_ATTACHMENT_BLUE_SIZE:
        case C.FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE:
          return depth ? 0 : 8;
        case C.FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE:
          return depth ? 24 : 0;
        case C.FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE:
          return 0;
      }
      this._fail(C.INVALID_ENUM);
      return null;
    }
    createRenderbuffer() {
      return this._create(RENDERBUFFER);
    }
    deleteRenderbuffer(renderbuffer) {
      this._delete(RENDERBUFFER, WebGLRenderbuffer, renderbuffer);
    }
    isRenderbuffer(renderbuffer) {
      return this._is(renderbuffer, WebGLRenderbuffer);
    }
    bindRenderbuffer(_target, renderbuffer) {
      const id = this._of(renderbuffer, WebGLRenderbuffer);
      if (id >= 0) this._call("bindRenderbuffer", id);
    }
    renderbufferStorage(_target, format, width, height) {
      this._call("renderbufferStorage", format >>> 0, width | 0, height | 0);
    }
    getRenderbufferParameter(_target, name) {
      const info = F.glRenderbufferInfo(this._id);
      if (!info) {
        this._fail(C.INVALID_OPERATION);
        return null;
      }
      const depth = [C.DEPTH_COMPONENT16, C.DEPTH_COMPONENT24, C.DEPTH_COMPONENT32F, C.DEPTH_STENCIL, C.DEPTH24_STENCIL8, C.DEPTH32F_STENCIL8].includes(info[2]);
      switch (name) {
        case C.RENDERBUFFER_WIDTH:
          return info[0];
        case C.RENDERBUFFER_HEIGHT:
          return info[1];
        case C.RENDERBUFFER_INTERNAL_FORMAT:
          return info[2];
        case C.RENDERBUFFER_RED_SIZE:
        case C.RENDERBUFFER_GREEN_SIZE:
        case C.RENDERBUFFER_BLUE_SIZE:
        case C.RENDERBUFFER_ALPHA_SIZE:
          return depth ? 0 : 8;
        case C.RENDERBUFFER_DEPTH_SIZE:
          return depth ? 24 : 0;
        case C.RENDERBUFFER_STENCIL_SIZE:
        case C.RENDERBUFFER_SAMPLES:
          return 0;
      }
      this._fail(C.INVALID_ENUM);
      return null;
    }
    readPixels(x, y, width, height, format, type, target, offset = 0) {
      if (this._lost) return;
      if (target === null || target === undefined) return this._fail(C.INVALID_VALUE);
      // Pixel buffers are not supported.
      if (!isView(target)) return this._fail(C.INVALID_OPERATION);
      if (format !== C.RGBA || (type !== C.UNSIGNED_BYTE && type !== C.FLOAT)) return this._fail(C.INVALID_OPERATION);
      if ((type === C.FLOAT) !== target instanceof Float32Array) return this._fail(C.INVALID_OPERATION);
      const out = bytesOf(target, offset);
      const needed = Math.max(width | 0, 0) * Math.max(height | 0, 0) * (type === C.FLOAT ? 16 : 4);
      if (!out || out.length < needed) return this._fail(C.INVALID_OPERATION);
      this._sync();
      const data = F.glReadPixels(this._id, [x | 0, y | 0, width | 0, height | 0, type]);
      if (data) out.set(data);
    }
  }

  // Calls that only pass their numbers on.
  for (const [name, native] of Object.entries({
    blendColor: "blendColor", blendEquationSeparate: "blendEquation", blendFuncSeparate: "blendFunc", clearColor: "clearColor",
    clearDepth: "clearDepth", colorMask: "colorMask", cullFace: "cullFace", depthFunc: "depthFunc", depthMask: "depthMask",
    depthRange: "depthRange", frontFace: "frontFace", lineWidth: "lineWidth", polygonOffset: "polygonOffset", scissor: "scissor",
    viewport: "viewport",
  })) {
    define(Base, name, function (...numbers) {
      this._call(native, ...numbers.map(Number));
    });
  }
  function define(type, name, value) {
    Object.defineProperty(type.prototype, name, { value, writable: true, enumerable: true, configurable: true });
  }
  // `uniform1f` to `uniform4uiv`, `uniformMatrix2fv` and the like.
  function uniforms(type, kinds, matrices) {
    for (const [suffix, kind] of kinds) {
      for (let size = 1; size <= 4; size++) {
        define(type, `uniform${size}${suffix}`, function (location, ...values) {
          this._uniform(location, kind, size, Array.from({ length: size }, (_, i) => Number(values[i])));
        });
        define(type, `uniform${size}${suffix}v`, function (location, values, offset = 0, length = 0) {
          const list = Array.from(values, Number);
          this._uniform(location, kind, size, offset || length ? list.slice(offset, length ? offset + length : undefined) : list);
        });
      }
    }
    for (const [columns, rows] of matrices) {
      define(type, `uniformMatrix${columns === rows ? columns : `${columns}x${rows}`}fv`, function (location, transpose, values, offset = 0, length = 0) {
        const at = this._at(location);
        if (at < 0) return;
        const list = Array.from(values, Number);
        const part = offset || length ? list.slice(offset, length ? offset + length : undefined) : list;
        F.glUniformMatrix(this._id, at, columns, rows, !!transpose, part);
      });
    }
  }
  uniforms(Base, [["f", "f"], ["i", "i"]], [[2, 2], [3, 3], [4, 4]]);
  for (let size = 1; size <= 4; size++) {
    define(Base, `vertexAttrib${size}fv`, function (index, values) {
      if (values.length < size) return this._fail(C.INVALID_VALUE);
      this[`vertexAttrib${size}f`](index, ...Array.from(values).slice(0, size));
    });
  }

  // ------------------------------------------------------------ versions

  class WebGLRenderingContext extends Base {}

  class WebGL2RenderingContext extends Base {
    createVertexArray() {
      return this._create(VERTEX_ARRAY);
    }
    deleteVertexArray(array) {
      this._delete(VERTEX_ARRAY, WebGLVertexArrayObject, array);
    }
    isVertexArray(array) {
      return this._is(array, WebGLVertexArrayObject);
    }
    bindVertexArray(array) {
      const id = this._of(array, WebGLVertexArrayObject);
      if (id >= 0) this._call("bindVertexArray", id);
    }
    drawArraysInstanced(mode, first, count, instances) {
      this._draw([mode >>> 0, first | 0, count | 0, instances | 0]);
    }
    drawElementsInstanced(mode, count, type, offset, instances) {
      this._draw([mode >>> 0, 0, count | 0, instances | 0, type >>> 0, Number(offset) || 0]);
    }
    drawRangeElements(mode, _start, _end, count, type, offset) {
      this.drawElements(mode, count, type, offset);
    }
    vertexAttribDivisor(index, divisor) {
      this._call("attribDivisor", index >>> 0, divisor >>> 0);
    }
    vertexAttribIPointer(index, size, type, stride, offset) {
      this._call("attribPointer", index >>> 0, size | 0, type >>> 0, 0, 1, stride | 0, Number(offset) || 0);
    }
    vertexAttribI4i(index, x, y, z, w) {
      this._call("attribInt", index >>> 0, x | 0, y | 0, z | 0, w | 0);
    }
    vertexAttribI4ui(index, x, y, z, w) {
      this._call("attribInt", index >>> 0, x >>> 0, y >>> 0, z >>> 0, w >>> 0);
    }
    vertexAttribI4iv(index, values) {
      this.vertexAttribI4i(index, ...values);
    }
    vertexAttribI4uiv(index, values) {
      this.vertexAttribI4ui(index, ...values);
    }
    bindBufferBase(target, _index, buffer) {
      this.bindBuffer(target, buffer);
    }
    bindBufferRange(target, _index, buffer) {
      this.bindBuffer(target, buffer);
    }

    texStorage2D(target, levels, internal, width, height) {
      const names = SIZED.get(internal >>> 0);
      if (!names) return this._fail(C.INVALID_ENUM);
      const [format, type] = names.map((name) => C[name]);
      if (levels > 0) this._call("texParameter", target >>> 0, C.TEXTURE_MAX_LEVEL, Math.min(levels, 13) - 1);
      const faces = target === C.TEXTURE_CUBE_MAP ? [0, 1, 2, 3, 4, 5].map((i) => C.TEXTURE_CUBE_MAP_POSITIVE_X + i) : [target >>> 0];
      for (let level = 0; level < Math.min(levels, 13); level++) {
        const [w, h] = [Math.max(width >> level, 1), Math.max(height >> level, 1)];
        for (const face of faces) F.glTexImage(this._id, [face, level, internal >>> 0, w, h, format, type, 1], null);
      }
    }
    renderbufferStorageMultisample(target, _samples, format, width, height) {
      this.renderbufferStorage(target, format, width, height);
    }
    blitFramebuffer(...numbers) {
      const [mask, filter] = numbers.splice(8, 2);
      this._sync();
      if (mask & C.COLOR_BUFFER_BIT) this._call("blitFramebuffer", ...numbers.map((v) => v | 0), filter === C.LINEAR ? 1 : 0);
    }
    clearBufferfv(buffer, index, values, offset = 0) {
      const color = buffer === C.COLOR;
      if (!color && buffer !== C.DEPTH) return this._fail(C.INVALID_ENUM);
      // There is a single color buffer.
      if (color && index) return;
      const name = color ? "clearColor" : "clearDepth";
      const old = F.glParameter(this._id, color ? C.COLOR_CLEAR_VALUE : C.DEPTH_CLEAR_VALUE) ?? [];
      this._call(name, ...Array.from(values, Number).slice(offset, offset + (color ? 4 : 1)));
      this.clear(color ? C.COLOR_BUFFER_BIT : C.DEPTH_BUFFER_BIT);
      this._call(name, ...old);
    }
    clearBufferfi(_buffer, _index, depth) {
      this.clearBufferfv(C.DEPTH, 0, [depth]);
    }
    // Stencil and integer buffers don't exist here.
    clearBufferiv() {}
    clearBufferuiv() {}
    drawBuffers() {}
    readBuffer() {}
    invalidateFramebuffer() {}
    invalidateSubFramebuffer() {}

    // Textures with a third axis are accepted and ignored.
    texImage3D() {}
    texSubImage3D() {}
    texStorage3D() {}
    copyTexSubImage3D() {}
    compressedTexImage3D() {}
    compressedTexSubImage3D() {}
    framebufferTextureLayer() {}

    copyBufferSubData() {
      this._fail(C.INVALID_OPERATION);
    }
    getBufferSubData() {
      this._fail(C.INVALID_OPERATION);
    }

    getFragDataLocation(program, name) {
      return this._linked(program) && !String(name).startsWith("gl_") ? 0 : -1;
    }
    getInternalformatParameter(_target, _format, name) {
      if (name === C.SAMPLES) return new Int32Array([4]);
      this._fail(C.INVALID_ENUM);
      return null;
    }
    getIndexedParameter() {
      return null;
    }
    getUniformIndices(program, names) {
      if (this._of(program, WebGLProgram) <= 0) return null;
      const list = this._active(program, true);
      return Array.from(names, (name) => {
        const i = list.findIndex((u) => u.name === name || u.name === `${name}[0]`);
        return i < 0 ? C.INVALID_INDEX : i;
      });
    }
    getActiveUniforms(program, indices, name) {
      if (this._of(program, WebGLProgram) <= 0) return null;
      const list = this._active(program, true);
      return Array.from(indices, (i) => {
        if (name === C.UNIFORM_TYPE) return list[i]?.type ?? 0;
        if (name === C.UNIFORM_SIZE) return list[i]?.size ?? 0;
        return name === C.UNIFORM_IS_ROW_MAJOR ? false : -1;
      });
    }
    getUniformBlockIndex() {
      return C.INVALID_INDEX;
    }
    getActiveUniformBlockParameter() {
      this._fail(C.INVALID_VALUE);
      return null;
    }
    getActiveUniformBlockName() {
      this._fail(C.INVALID_VALUE);
      return null;
    }
    uniformBlockBinding() {
      this._fail(C.INVALID_VALUE);
    }

    // Everything is drawn by the time a call returns.
    fenceSync() {
      return this._stub(WebGLSync);
    }
    clientWaitSync() {
      return C.ALREADY_SIGNALED;
    }
    waitSync() {}
    getSyncParameter(_sync, name) {
      const values = { [C.OBJECT_TYPE]: C.SYNC_FENCE, [C.SYNC_CONDITION]: C.SYNC_GPU_COMMANDS_COMPLETE, [C.SYNC_STATUS]: C.SIGNALED, [C.SYNC_FLAGS]: 0 };
      return values[name] ?? null;
    }
    beginQuery() {}
    endQuery() {}
    getQuery() {
      return null;
    }
    // Answers as if something was visible.
    getQueryParameter(_query, name) {
      return name === C.QUERY_RESULT_AVAILABLE ? true : 1;
    }
    bindSampler() {}
    samplerParameteri() {}
    samplerParameterf() {}
    getSamplerParameter() {
      return null;
    }
    bindTransformFeedback() {}
    transformFeedbackVaryings() {}
    getTransformFeedbackVarying() {
      return null;
    }
    beginTransformFeedback() {
      this._fail(C.INVALID_OPERATION);
    }
    endTransformFeedback() {
      this._fail(C.INVALID_OPERATION);
    }
    pauseTransformFeedback() {
      this._fail(C.INVALID_OPERATION);
    }
    resumeTransformFeedback() {
      this._fail(C.INVALID_OPERATION);
    }
    _stub(type) {
      if (this._lost) return null;
      const object = new type();
      Object.defineProperties(object, { _c: { value: this._id }, _gone: { value: false, writable: true } });
      return object;
    }
  }
  uniforms(WebGL2RenderingContext, [["ui", "u"]], [[2, 3], [2, 4], [3, 2], [3, 4], [4, 2], [4, 3]]);
  for (const [name, type] of Object.entries({
    Query: WebGLQuery, Sampler: WebGLSampler, TransformFeedback: WebGLTransformFeedback, Sync: WebGLSync,
  })) {
    if (name !== "Sync") {
      define(WebGL2RenderingContext, `create${name}`, function () {
        return this._stub(type);
      });
    }
    define(WebGL2RenderingContext, `delete${name}`, (object) => {
      if (object) object._gone = true;
    });
    define(WebGL2RenderingContext, `is${name}`, function (object) {
      return this._is(object, type);
    });
  }

  // Constants and methods are on each class, as pages that patch or copy
  // them expect; `Base` is not something they know.
  for (const type of [WebGLRenderingContext, WebGL2RenderingContext]) {
    for (const [name, property] of Object.entries(Object.getOwnPropertyDescriptors(Base.prototype))) {
      if (name === "constructor" || Object.hasOwn(type.prototype, name)) continue;
      Object.defineProperty(type.prototype, name, property);
    }
    for (const target of [type, type.prototype]) {
      constants(target, GL1);
      if (type === WebGL2RenderingContext) constants(target, GL2);
    }
    Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
  }

  // ---------------------------------------------------------- extensions

  const loseContext = (gl) => ({
    loseContext() {
      if (gl._lost) return gl._fail(C.INVALID_OPERATION);
      F.glLose(gl._id);
      gl._loseNow();
    },
    restoreContext() {
      if (!gl._lost) return gl._fail(C.INVALID_OPERATION);
      setTimeout(() => {
        F.glFree(gl._id);
        gl._start();
        if (!gl._lost) gl.canvas?.dispatchEvent?.(new WebGLContextEvent("webglcontextrestored"));
      }, 0);
    },
  });
  const debugInfo = () => ({ UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246 });
  const two = WebGL2RenderingContext.prototype;
  const none = () => ({});
  const colorFloat = () => ({
    RGBA32F_EXT: 0x8814, RGB32F_EXT: 0x8815, RGBA16F_EXT: 0x881a, RGB16F_EXT: 0x881b,
    FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE_EXT: 0x8211, UNSIGNED_NORMALIZED_EXT: 0x8c17,
  });
  const EXTENSIONS = [
    {
      ANGLE_instanced_arrays: (gl) => ({
        VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: 0x88fe,
        drawArraysInstancedANGLE: two.drawArraysInstanced.bind(gl),
        drawElementsInstancedANGLE: two.drawElementsInstanced.bind(gl),
        vertexAttribDivisorANGLE: two.vertexAttribDivisor.bind(gl),
      }),
      EXT_blend_minmax: () => ({ MIN_EXT: 0x8007, MAX_EXT: 0x8008 }),
      EXT_color_buffer_half_float: colorFloat,
      EXT_frag_depth: none,
      EXT_shader_texture_lod: none,
      OES_element_index_uint: none,
      OES_standard_derivatives: () => ({ FRAGMENT_SHADER_DERIVATIVE_HINT_OES: 0x8b8b }),
      OES_texture_float: none,
      OES_texture_float_linear: none,
      OES_texture_half_float: () => ({ HALF_FLOAT_OES }),
      OES_texture_half_float_linear: none,
      OES_vertex_array_object: (gl) => ({
        VERTEX_ARRAY_BINDING_OES: 0x85b5,
        createVertexArrayOES: two.createVertexArray.bind(gl),
        deleteVertexArrayOES: two.deleteVertexArray.bind(gl),
        isVertexArrayOES: two.isVertexArray.bind(gl),
        bindVertexArrayOES: two.bindVertexArray.bind(gl),
      }),
      WEBGL_color_buffer_float: colorFloat,
      WEBGL_debug_renderer_info: debugInfo,
      WEBGL_lose_context: loseContext,
    },
    {
      EXT_color_buffer_float: none,
      OES_texture_float_linear: none,
      WEBGL_debug_renderer_info: debugInfo,
      WEBGL_lose_context: loseContext,
    },
  ];

  // The context for a canvas, or null if there are too many. The caller
  // keeps it: a canvas has one. `_id` is its number for gl.rs.
  function webgl(canvas, version, attributes) {
    const type = version > 1 ? WebGL2RenderingContext : WebGLRenderingContext;
    const context = new type(making, canvas, attributes ?? {}, version > 1 ? 2 : 1);
    return context._id ? context : null;
  }

  I.provide("webgl", {
    webgl,
    WebGLRenderingContext, WebGL2RenderingContext, WebGLObject, WebGLProgram, WebGLShader, WebGLBuffer, WebGLTexture, WebGLFramebuffer,
    WebGLRenderbuffer, WebGLVertexArrayObject, WebGLQuery, WebGLSampler, WebGLSync, WebGLTransformFeedback, WebGLUniformLocation,
    WebGLActiveInfo, WebGLShaderPrecisionFormat, WebGLContextEvent,
  });
  I.webgl = webgl;
});
