// Draws the line around a window and its shadow. The area of the window itself stays clear.

precision highp float;

uniform vec2 size;
uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// The space between the window and the edge of this picture.
uniform float margin;
uniform float radius;
uniform float blur;
uniform float shade;
uniform vec3 line_color;

const float LINE = 1.0;

// The distance to the edge of a rectangle with round corners. It is negative inside.
float distance_to(vec2 at, vec2 middle, float round) {
    vec2 outside = abs(at) - middle + round;
    return length(max(outside, 0.0)) + min(max(outside.x, outside.y), 0.0) - round;
}

void main() {
    vec2 at = (v_coords - 0.5) * size;
    vec2 middle = size * 0.5 - margin;
    float window = distance_to(at, middle, radius);
    // The line begins one pixel below the edge of the window, which is not sharp in the corners.
    float below = clamp(window + 1.5, 0.0, 1.0);
    float line = clamp(0.5 + LINE - window, 0.0, 1.0);

    float away = distance_to(at - vec2(0.0, blur * 0.25), middle, radius);
    float fade = 1.0 - clamp(away / blur, 0.0, 1.0);
    float dark = shade * fade * fade;

    vec4 color = vec4(line_color * line, line + dark * (1.0 - line)) * below * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        color = vec4(0.0, 0.2, 0.0, 0.2) + color * 0.8;
#endif

    gl_FragColor = color;
}
