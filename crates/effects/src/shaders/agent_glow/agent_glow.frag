// The edge glow of a screen that an agent controls: three soft bands along all
// four edges, coloured by a conic gradient around the screen centre that
// turns with time. It follows the glow of the CrownOS UI kit, where a wide,
// a middle and a thin ring are each blurred and added with screen blending.
//
// A pixel shader: it has no buffer to sample and draws every pixel itself.

#if defined(GL_FRAGMENT_PRECISION_HIGH)
precision highp float;
#else
precision mediump float;
#endif

// Supplied by the renderer for every pixel program.
uniform vec2 size;
uniform float alpha;
varying vec2 v_coords;

#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// The agent's colour, a lighter tint of it and a deeper shade, not premultiplied.
uniform vec3 color_main;
uniform vec3 color_light;
uniform vec3 color_deep;
// Turns of the gradient since the glow started.
uniform float turns;
// Physical pixels per logical pixel, so the bands keep their logical width.
uniform float density;
// How far the glow sits outside its rect, in logical pixels: it grows outward as it fades.
uniform float spread;

const float TAU = 6.2831853;

// One ring `width` wide along the edge, blurred by `blur`, at `distance` from the edge.
float band(float distance, float width, float blur) {
    return 1.0 - smoothstep(width - blur, width + blur, distance);
}

// The kit's stops (agent colour at 0 and 0.5, tint at 0.25 and 0.75, shade
// at 0.12 and 0.62), as smooth weights around the circle.
vec3 conic(float t) {
    float light = 0.5 - 0.5 * cos(t * 2.0 * TAU);
    float deep = pow(max(cos((t - 0.12) * 2.0 * TAU), 0.0), 6.0);
    vec3 color = mix(color_main, color_light, light);
    return mix(color, color_deep, deep * 0.7);
}

void main() {
    vec2 pixel = v_coords * size;
    vec2 to_edge = min(pixel, size - pixel) / density + vec2(spread);
    float distance = max(min(to_edge.x, to_edge.y), 0.0);

    float wide = band(distance, 26.0, 30.0) * 0.75;
    float mid = band(distance, 8.0, 7.0) * 0.95;
    float line = band(distance, 2.0, 1.2);

    vec2 centred = pixel - size * 0.5;
    float t = fract(atan(centred.y, centred.x) / TAU + turns);
    vec3 color = conic(t);
    vec3 bright = min(color * 1.35 + vec3(0.08), vec3(1.0));

    // Screen-like: the bands add up, and no band makes the glow exceed white.
    float strength = 1.0 - (1.0 - wide) * (1.0 - mid) * (1.0 - line);
    vec3 rgb = mix(color, bright, line / max(strength, 0.0001));
    float a = strength * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        rgb = mix(rgb, vec3(0.0, 0.2, 0.0), 0.2);
#endif

    gl_FragColor = vec4(rgb * a, a);
}
