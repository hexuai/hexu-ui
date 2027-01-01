#if NEW_SHADER_INTERFACE
    #define I in
    #define O out
    #define FLAT flat
#else
    #define I attribute
    #define O varying
    #define FLAT
#endif

#ifdef GL_ES
    #if defined(GL_FRAGMENT_PRECISION_HIGH) && GL_FRAGMENT_PRECISION_HIGH == 1
        precision highp float;
    #else
        precision mediump float;
    #endif
#endif

uniform vec2 u_screen_size;
I vec2 a_pos;
I vec4 a_srgba;
FLAT O vec4 v_rgba_in_gamma;

void main() {
    gl_Position = vec4(
                      2.0 * a_pos.x / u_screen_size.x - 1.0,
                      1.0 - 2.0 * a_pos.y / u_screen_size.y,
                      0.0,
                      1.0);
    v_rgba_in_gamma = a_srgba / 255.0;
}
