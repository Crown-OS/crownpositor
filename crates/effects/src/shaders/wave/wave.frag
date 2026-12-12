#version 100

// Replaced by the renderer with the `#define`s for the variant being compiled:
// EXTERNAL, NO_ALPHA and DEBUG_FLAGS. Must stay on a line of its own.
//_DEFINES_

#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

#if defined(GL_FRAGMENT_PRECISION_HIGH)
precision highp float;
#else
precision mediump float;
#endif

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

uniform vec2 scene_size;
uniform vec2 origin;
uniform vec2 right_axis;
uniform float progress;
uniform vec4 accent;

// The frame is copied in GL orientation, including the output transform.
vec3 scene(vec2 pixel) {
    return texture2D(tex, clamp(pixel / scene_size, 0.0, 1.0)).rgb;
}

void main() {
    vec2 pixel = gl_FragCoord.xy;
    vec2 delta = pixel - origin;
    float distance_px = length(delta);
    vec2 normal = delta / max(1.0, distance_px);
    float width = min(scene_size.x, scene_size.y) * 0.12;
    float reach = length(max(origin, scene_size - origin)) + width;
    float radius = reach * (1.0 - pow(1.0 - progress, 1.35));
    float q = (distance_px - radius) / width;
    float front = exp(-q*q * 1.7);
    float crest = exp(-9.0 * (q + 0.21) * (q + 0.21));
    float halo = exp(-q*q * 0.38);
    float wake = exp(-3.0 * (q + 1.1) * (q + 1.1));
    vec2 edge = min(pixel, scene_size - pixel);
    float rim = exp(-min(edge.x, edge.y) / (0.65 * width)) * (1.0 - smoothstep(-1.0, 0.0, q));
    float fade = smoothstep(0.0, 0.12, progress) * (1.0 - smoothstep(0.66, 1.0, progress));
    float coverage = fade * min(1.0, halo + 0.55 * rim);
    if (coverage < 0.003) {
        gl_FragColor = vec4(0.0);
        return;
    }

    // A convex crest compresses the image in front and stretches its wake.
    vec2 bent = pixel - normal * width * (0.46 * q * front + 0.075 * wake);
    vec2 split = normal * width * (0.046 * front + 0.012 * wake);
    vec2 tap = vec2(0.037, 0.016) * width * front;
    vec2 cross_tap = vec2(-tap.y, tap.x);
    vec3 refracted = vec3(scene(bent + split).r, scene(bent).g, scene(bent - split).b);
    vec3 soft = (scene(bent + tap) + scene(bent - tap)
        + scene(bent + cross_tap) + scene(bent - cross_tap)) * 0.25;
    vec3 color = mix(refracted, soft, 0.57 * front);

    float side = dot(normal, right_axis);
    vec3 spectrum = mix(vec3(0.53, 0.24, 1.0), vec3(1.0, 0.23, 0.65), smoothstep(-1.0, -0.32, side));
    spectrum = mix(spectrum, vec3(1.0, 0.76, 0.53), smoothstep(-0.38, 0.12, side));
    spectrum = mix(spectrum, vec3(0.14, 0.82, 1.0), smoothstep(0.1, 0.65, side));
    spectrum = mix(spectrum, vec3(0.27, 0.34, 1.0), smoothstep(0.6, 1.0, side));
    vec3 light = mix(spectrum, accent.rgb, accent.a);
    color *= 1.0 - 0.16 * wake;
    color += (1.0 - color) * light * (0.41 * front + 0.16 * halo + 0.52 * rim);
    color = mix(color, light, 0.15 * front);
    // A pale highlight just inside the leading edge gives the ring depth.
    color = mix(color, mix(light, vec3(1.0), 0.76), 0.38 * crest);
#if defined(DEBUG_FLAGS)
    color = mix(color, vec3(0.0, 1.0, 0.0), 0.2 * tint);
#endif
    gl_FragColor = vec4(color, 1.0) * (coverage * alpha);
}
