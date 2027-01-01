#ifdef GL_ES
    #if defined(GL_FRAGMENT_PRECISION_HIGH) && GL_FRAGMENT_PRECISION_HIGH == 1
        precision highp float;
    #else
        precision mediump float;
    #endif
#endif

#if NEW_SHADER_INTERFACE
    flat in vec4 v_rgba_in_gamma;
    out vec4 f_color;
    #define gl_FragColor f_color
#else
    varying vec4 v_rgba_in_gamma;
#endif

void main() {
    gl_FragColor = v_rgba_in_gamma;
}
