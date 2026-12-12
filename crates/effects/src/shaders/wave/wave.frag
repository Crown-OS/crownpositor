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
    // The scratch texture has half the resolution of the output.
    vec2 inset = 1.0 / scene_size;
    return texture2D(tex, clamp(pixel / scene_size, inset, 1.0 - inset)).rgb;
}

float bell(float x) {
    return exp(-x * x);
}

void main() {
    vec2 pixel = gl_FragCoord.xy;
    float short_side = min(scene_size.x, scene_size.y);

    // Start round, then expand along the longer axis. Measure the front
    // and the farthest corner in the same space so even ultrawide outputs
    // get the entire crest before the edge glow begins to fade.
    vec2 stretch = mix(vec2(1.0), scene_size / short_side,
                       0.86 * smoothstep(0.0, 0.44, progress));
    vec2 delta = (pixel - origin) / stretch;
    float distance_px = length(delta);
    vec2 normal = delta / max(1.0, distance_px);
    float reach = length(max(origin, scene_size - origin) / stretch);
    float travel = progress / 0.60;
    float radius = reach * travel * mix(0.72, 1.0, travel);
    float width = short_side * mix(0.11, 0.22, smoothstep(0.0, 0.38, progress));
    float q = (distance_px - radius) / width;
    float front = bell(1.45 * q);
    float crest = bell(3.4 * (q + 0.12));
    float wake = bell(1.25 * (q + 1.05));
    float halo = bell(0.74 * q);

    // The front leaves a wash along each edge as it passes. Let the
    // wash contract to a narrow rim while the center clears.
    vec2 edge = min(pixel, scene_size - pixel);
    float settle = smoothstep(0.52, 1.0, progress);
    float rim_width = short_side * mix(0.095, 0.009, settle);
    float rim = exp(-min(edge.x, edge.y) / rim_width) * (1.0 - smoothstep(-0.95, 0.0, q));
    float fade = smoothstep(0.0, 0.14, progress) * (1.0 - smoothstep(0.72, 1.0, progress));
    float strength = fade * min(1.0, 1.24 * halo + 0.42 * wake + 0.88 * rim);
    // Ease the displacement itself to zero before blending the original
    // pixels back in. Otherwise text appears twice as the band passes.
    float coverage = smoothstep(0.0, 0.34, strength);
    if (coverage < 0.003) {
        gl_FragColor = vec4(0.0);
        return;
    }

    // Push the scene outward just ahead of the light, then draw it back
    // in the wake. Taper displacement at the origin to avoid a pinched center.
    float push = bell(1.16 * (q - 0.30));
    vec2 radial = normal * stretch * width * strength * smoothstep(0.0, 1.5, distance_px / width);
    // Keep the outward sample inside the screen. Pulling a clamped edge
    // texel across the wake would leave a solid streak at the border.
    vec2 rebound = radial * smoothstep(vec2(0.0), 0.57 * width * stretch, edge);
    vec2 bent = pixel - radial * (0.52 * push) + rebound * (0.23 * wake);
    vec2 split = rebound * (0.055 * halo + 0.016 * wake);
    vec3 refracted = vec3(scene(bent + split).r, scene(bent).g, scene(bent - split).b);

    // Blur across the crest, leaving the RGB fringes and the returning
    // image visible to either side of it.
    vec2 along = radial * (0.051 * front + 0.019 * wake);
    vec2 across = vec2(-along.y, along.x) * 0.68;
    vec3 soft = scene(bent) * 0.25
        + (scene(bent + along) + scene(bent - along)
        + scene(bent + across) + scene(bent - across)) * 0.125
        + (scene(bent + along + across) + scene(bent - along - across)
        + scene(bent + along - across) + scene(bent - along + across)) * 0.0625;
    vec3 color = mix(refracted, soft, min(1.0, 0.94 * front + 0.34 * wake));

    // The outer band runs pink to peach, and the inside reflects violet
    // and cyan. Keep the palette aligned with the displayed orientation.
    float side = dot(normal, right_axis);
    vec3 outside = mix(vec3(1.0, 0.15, 0.49), vec3(0.71, 0.46, 1.0), smoothstep(-0.68, 0.04, side));
    outside = mix(outside, vec3(1.0, 0.55, 0.23), smoothstep(0.10, 0.74, side));
    vec3 inside = mix(vec3(0.48, 0.23, 1.0), vec3(0.05, 0.75, 1.0), smoothstep(-0.55, 0.72, side));
    vec3 spectrum = mix(inside, outside, smoothstep(-0.42, 0.31, q));
    // Let the reflected colors drift along the edges after the crest passes.
    vec2 tangent = vec2(-right_axis.y, right_axis.x);
    float phase = dot(normal, tangent) * 2.6 + side * 1.5 + progress * 6.0;
    vec3 reflection = 0.58 + 0.42 * cos(phase + vec3(0.0, 2.1, 4.2));
    spectrum = mix(spectrum, reflection, rim * (1.0 - front));
    vec3 light = mix(spectrum, accent.rgb, accent.a);
    vec3 unlit = color;
    color *= 1.0 - 0.18 * wake;
    color += (1.0 - color) * light * (0.45 * front + 0.19 * halo + 0.60 * rim);
    color = mix(color, light, 0.14 * front);
    color = mix(color, mix(light, vec3(1.0), 0.82), 0.44 * crest);
    color = mix(unlit, color, strength);
#if defined(DEBUG_FLAGS)
    color = mix(color, vec3(0.0, 1.0, 0.0), 0.2 * tint);
#endif
    gl_FragColor = vec4(color, 1.0) * (coverage * alpha);
}
