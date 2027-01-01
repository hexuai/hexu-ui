#ifdef GL_ES
    // To avoid weird distortion issues when rendering text etc, we want highp if possible.
    // But apparently some devices don't support it, so we have to check first.
    #if defined(GL_FRAGMENT_PRECISION_HIGH) && GL_FRAGMENT_PRECISION_HIGH == 1
        precision highp float;
    #else
        precision mediump float;
    #endif
#endif

uniform sampler2D u_sampler;
// The share of the colour that is gone: 1.0 draws in shades from ink to paper.
uniform float u_greyscale;
#if FAST_WHITE_ZERO
// 1.0 when the bound texture has an opaque white pixel at (0, 0) (font atlas).
uniform float u_white_zero;
#endif

#if NEW_SHADER_INTERFACE
    in vec4 v_rgba_in_gamma;
    in vec2 v_tc;
    out vec4 f_color;
    // a dirty hack applied to support webGL2
    #define gl_FragColor f_color
    #define texture2D texture
#else
    varying vec4 v_rgba_in_gamma;
    varying vec2 v_tc;
#endif

// -----------------------------------------------
// Adapted from
// https://www.shadertoy.com/view/llVGzG
// Originally presented in:
// Jimenez 2014, "Next Generation Post-Processing in Call of Duty"
//
// A good overview can be found in
// https://blog.demofox.org/2022/01/01/interleaved-gradient-noise-a-different-kind-of-low-discrepancy-sequence/
// via https://github.com/rerun-io/rerun/
float interleaved_gradient_noise(vec2 n) {
    float f = 0.06711056 * n.x + 0.00583715 * n.y;
    return fract(52.9829189 * fract(f));
}

vec3 dither_interleaved(vec3 rgb, float levels) {
    float noise = interleaved_gradient_noise(gl_FragCoord.xy);
    // scale down the noise slightly to ensure flat colors aren't getting dithered
    noise = (noise - 0.5) * 0.95;
    return rgb + noise / (levels - 1.0);
}

// See shown_color in egui.wgsl of egui-wgpu.
vec3 shown_color(vec4 color) {
    vec3 ink = vec3(20.0, 20.0, 19.0) / 255.0;
    vec3 paper = vec3(247.0, 245.0, 239.0) / 255.0;
    vec3 weights = vec3(0.299, 0.587, 0.114);
    float light = dot(color.rgb - ink * color.a, weights) / dot(paper - ink, weights);
    float warm = 4.0 * light * max(color.a - light, 0.0) / max(color.a, 1.0 / 255.0);
    vec3 shade = ink * color.a + (paper - ink) * light + vec3(2.0, 0.0, -6.0) / 255.0 * warm;
    return mix(color.rgb, shade, u_greyscale);
}

void main() {
#if FAST_WHITE_ZERO
    vec4 frag_color_gamma = v_rgba_in_gamma;
    if (u_white_zero < 0.5 || v_tc.x != 0.0 || v_tc.y != 0.0) {
        frag_color_gamma *= texture2D(u_sampler, v_tc);
    }
    if (u_greyscale > 0.0) {
        frag_color_gamma.rgb = shown_color(frag_color_gamma);
    }
#else
    vec4 texture_in_gamma = texture2D(u_sampler, v_tc);

    // We multiply the colors in gamma space, because that's the only way to get text to look right.
    vec4 frag_color_gamma = v_rgba_in_gamma * texture_in_gamma;

    frag_color_gamma.rgb = shown_color(frag_color_gamma);
#endif

    // Dither the float color down to eight bits to reduce banding.
    // This step is optional for egui backends.
#if DITHERING
    frag_color_gamma.rgb = dither_interleaved(frag_color_gamma.rgb, 256.);
#endif
    gl_FragColor = frag_color_gamma;
}
