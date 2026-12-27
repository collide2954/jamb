#version 100

// Draws a part of a window without its corners.

//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

precision highp float;

#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif

uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// From the pixels of the target to those of the output.
uniform mat3 to_output;
// The position and the size of the window on the output.
uniform vec4 frame;
uniform float radius;

// The distance to the edge of a rectangle with round corners. It is negative inside.
float distance_to(vec2 at, vec2 middle, float round) {
    vec2 outside = abs(at) - middle + round;
    return length(max(outside, 0.0)) + min(max(outside.x, outside.y), 0.0) - round;
}

void main() {
    vec4 color = texture2D(tex, v_coords);

#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif

    vec2 at = (to_output * vec3(gl_FragCoord.xy, 1.0)).xy;
    vec2 middle = frame.zw * 0.5;
    float inside = clamp(0.5 - distance_to(at - frame.xy - middle, middle, radius), 0.0, 1.0);
    color *= alpha * inside;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
