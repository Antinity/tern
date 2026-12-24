// Panes of glass: what lies below a pane is copied, blurred in a chain of halves, and drawn again through
// a lens. The other half, with what a pane is asked for, is glass.rs.
//
// The proportions follow what others have measured of Apple's glass (see THIRD_PARTY.md): only the rim bends,
// a quarter of the shorter side wide, and shows what lies further inside, squeezed and mirrored; a wide blur
// is laid into the clear picture so that text below calms down; brightness is squeezed into a range that the
// text above can stand on; and there is no border, only light where the rim faces up or down.

#include "shaders.hlsl"

cbuffer GlassParams: register(b2) {
    // One pixel of the texture that is drawn to and of the one that is read, as shares of their size.
    // To a pane the second is one pixel of the copy.
    float2 target_texel;
    float2 source_texel;
    // The middle of the last pixel that holds something, in the texture that is read.
    float2 source_last;
    // Where the copy begins in the window.
    float2 origin;
};

Texture2D<float4> t_soft: register(t0);
// The places before it belong to the paths, for the whole frame.
Texture2D<float4> t_sharp: register(t4);

/*
**
**              The chain of halves
**
*/

float4 glass_pass_vertex(uint vertex_id: SV_VertexID): SV_Position {
    float2 corner = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    return float4(corner * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}

// Where the copy ends it goes on mirrored: a last line that is repeated would flash while something scrolls
// over the edge of the window.
float2 within(float2 uv) {
    float2 end = source_last + 0.5 * source_texel;
    uv = end - abs(end - abs(uv));
    return clamp(uv, 0.5 * source_texel, source_last);
}

float3 source_at(float2 uv) {
    return t_soft.SampleLevel(s_sprite, within(uv), 0.0).rgb;
}

// Half the size, from thirteen places in the shape of a diamond: a plain average of four would show its
// squares and flicker while something moves below. Level n is as soft as a Gaussian blur of 1.21 * 2^n.
float4 glass_down_fragment(float4 position: SV_Position): SV_Target {
    float2 uv = position.xy * target_texel;
    float2 near = 1.96 * source_texel;
    float2 x = float2(near.x, 0.0);
    float2 y = float2(0.0, near.y);
    float3 sum = 0.1050 * source_at(uv);
    sum += 0.0900 * (source_at(uv + x) + source_at(uv - x) + source_at(uv + y) + source_at(uv - y));
    sum += 0.0771 * (source_at(uv + x + y) + source_at(uv - x + y) + source_at(uv + x - y) + source_at(uv - x - y));
    sum += 0.0566 * (source_at(uv + 2.0 * x) + source_at(uv - 2.0 * x) + source_at(uv + 2.0 * y) + source_at(uv - 2.0 * y));
    return float4(sum / 0.9998, 1.0);
}

/*
**
**              Panes
**
*/

// All of it is worked out once for a pane, in pixels of the screen.
struct GlassFragmentInput {
    float4 position: SV_Position;
    // Its middle and half its size.
    nointerpolation float4 box: TEXCOORD0;
    // The radius of its corners, one pixel of the interface, 1 on a dark look, the transparency.
    nointerpolation float4 shape: TEXCOORD1;
    // How wide the bent rim is, how far it looks inwards, how much it leans towards the middle, and
    // half the shorter side.
    nointerpolation float4 lens: TEXCOORD2;
    // The same for the ray that looks outwards at the very edge: how wide, how far, and its share.
    // Then how much of the wide blur is laid into the picture.
    nointerpolation float4 edge: TEXCOORD3;
    // Blur in pixels: in the middle, one pixel inside the edge, at the edge, and of the wide blur.
    nointerpolation float4 blur: TEXCOORD4;
    // The range brightness is squeezed into, how colourful it becomes, and how much bright places are held back.
    nointerpolation float4 tone: TEXCOORD5;
    // The colour of the surface, and its share.
    nointerpolation float4 veil: TEXCOORD6;
    // Colour from around a large pane: how far away, how soft, its share. Then the limit for text.
    nointerpolation float4 spill: TEXCOORD7;
    // Light on the rim: above, below, at the sides, and the glow behind it.
    nointerpolation float4 light: TEXCOORD8;
    // The shadow: how dark, how soft, how far down. Then how dark the line around the pane is.
    nointerpolation float4 shade: TEXCOORD9;
};

float share_of(float value, float from, float to) {
    return saturate((value - from) / (to - from));
}

GlassFragmentInput glass_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    uint quad_id = batch_start_index + instance_id;
    Quad quad = quads[quad_id];
    // In the order of `Glass::paint` in glass.rs.
    LinearColorStop first = quad.background.colors[0];
    LinearColorStop second = quad.background.colors[1];
    float radius = first.color.h;
    float margin = first.color.s;
    float scale = first.color.l;
    float packed = first.percentage;
    bool dark = second.color.h > 0.5;
    bool frosted = second.color.s > 0.5;
    bool strip = second.color.s > 1.5;
    float clarity = second.color.l;
    float limit = second.percentage;

    float3 tint;
    tint.r = floor(packed / 65536.0);
    tint.g = floor((packed - tint.r * 65536.0) / 256.0);
    tint.b = packed - tint.r * 65536.0 - tint.g * 256.0;
    tint /= 255.0;

    GlassFragmentInput output;
    float2 half_size = 0.5 * quad.bounds.size - margin;
    output.box = float4(quad.bounds.origin + 0.5 * quad.bounds.size, half_size);
    output.shape = float4(radius, scale, dark ? 1.0 : 0.0, first.color.a);

    // What is larger looks like a thicker piece of the same glass.
    float side = 2.0 * min(half_size.x, half_size.y) / scale;
    float large = share_of(side, 64.0, 160.0);
    // How much of the wide blur is laid in: half at the usual clarity, all of it in frosted glass.
    float fog = frosted ? 1.0 : 1.0 - clarity;

    output.lens = float4(
        min(0.25 * side, 20.0) * scale,
        frosted ? 0.0 : min(0.5 * side, 60.0) * scale,
        0.5 * share_of(side, 64.0, 80.0),
        0.5 * side * scale);
    output.edge = float4(max(16.0, side / 5.0) * scale, max(16.0, side / 4.0) * scale, frosted ? 0.0 : 0.6, fog);
    output.blur = float4(lerp(2.2, 7.8, large), lerp(1.6, 3.9, large), 4.9, frosted ? 17.0 : 14.0) * scale;
    if (dark) {
        output.tone = float4(0.125, 1.125, 1.3, lerp(0.60, 0.35, share_of(side, 64.0, 104.0)));
        output.veil = float4(tint, fog < 0.5 ? 0.3 * fog : 0.15 + 0.7 * (fog - 0.5));
        output.light = float4(0.36, 0.27, 0.15, 0.12);
        output.shade = float4(lerp(0.10, 0.36, large), lerp(8.0, 12.0, large) * scale, lerp(2.0, 5.0, large) * scale, lerp(0.40, 0.70, large));
        output.spill = float4(0.35 * side * scale, 0.34 * min(side, 320.0) * scale, 0.8 * large, -limit);
    } else {
        output.tone = float4(0.40, 1.03, 1.2, 0.94);
        output.veil = float4(tint, fog < 0.5 ? 0.4 * fog : 0.2 + 0.6 * (fog - 0.5));
        output.light = float4(0.11, 0.10, 0.0, 0.03);
        output.shade = float4(lerp(0.08, 0.28, large), lerp(8.0, 11.0, large) * scale, lerp(2.0, 4.0, large) * scale, lerp(0.16, 0.20, large));
        output.spill = float4(0.35 * side * scale, 0.34 * min(side, 320.0) * scale, 0.5 * large, limit);
    }

    if (strip) {
        output.light = 0.0;
        output.shade.x = 0.0;
        output.shade.w = 0.0;
        output.spill.z = 0.0;
    }

    // Only as far as the shadow reaches; the rest of the quad is there to be drawn after what the blur needs.
    float reach = min(margin, output.shade.z + 2.6 * output.shade.y);
    Bounds drawn;
    drawn.origin = output.box.xy - half_size - reach;
    drawn.size = 2.0 * (half_size + reach);
    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    ClippedVertex vertex = clip_to_mask(unit_vertex, drawn, quad.content_mask);
    output.position = to_device_position_impl(vertex.position);
    output.position.z = quad_depth(quad_id);
    return output;
}

struct Outline {
    // How far outside the shape, negative inside.
    float distance;
    // Which way out is, at the outline.
    float2 normal;
    // The same for the lens, which turns more softly around the corners.
    float2 bend;
};

// A rounded rectangle whose corners begin early and gently, as Apple's do, where its sides are long enough.
// Ends that are half circles stay half circles.
Outline outline_at(float2 p, float2 half_size, float radius) {
    float2 mirror = float2(p.x < 0.0 ? -1.0 : 1.0, p.y < 0.0 ? -1.0 : 1.0);
    float2 a = abs(p) - half_size;
    float room = min(half_size.x, half_size.y);

    float2 q = a + radius;
    float2 c = max(q, 0.0);
    float far = length(c);
    float round_ = far + min(max(q.x, q.y), 0.0) - radius;

    // The corner takes up this much of each side.
    float extent = max(1.52866 * radius, 0.01);
    float2 e = a + extent;
    float2 v = max(e, 0.0) / extent;
    float len = length(v);
    float ratio = min(v.x, v.y) / max(max(v.x, v.y), 1e-5);
    float fit = 0.26853 + ratio * (1.26803 + ratio * (-3.64122 + ratio * (3.15601 - 0.92605 * ratio)));
    float gentle = min(max(e.x, e.y), 0.0) + extent * (len - 1.0 / (1.0 - ratio * ratio * min(len, 1.0) * fit));
    float share = share_of(room, radius, extent);

    Outline o;
    o.distance = lerp(round_, gentle, share);
    float2 axis = a.x > a.y ? float2(1.0, 0.0) : float2(0.0, 1.0);
    o.normal = (far > 1e-4 ? c / far : axis) * mirror;
    float2 w = max(a + min(extent, room), 0.0);
    float wide = length(w);
    o.bend = (wide > 1e-4 ? w / wide : axis) * mirror;
    return o;
}

float light_of(float3 colour) {
    return dot(colour, float3(0.2126, 0.7152, 0.0722));
}

// The level of the chain that is as soft as this.
float level_of(float blur) {
    return 0.5 * log2(1.0 + blur * blur / 1.46);
}

// What lies below a point, `level` halves soft. The first half of the chain is the first level of `t_soft`.
float3 seen_at(float2 p, float level) {
    float2 uv = within(p * source_texel);
    float3 soft = t_soft.SampleLevel(s_sprite, uv, max(level - 1.0, 0.0)).rgb;
    if (level >= 1.0) {
        return soft;
    }
    return lerp(t_sharp.SampleLevel(s_sprite, uv, 0.0).rgb, soft, level);
}

// The same for wide blurs, whose few pixels would show: four places, weighed as a cubic curve.
float3 seen_softly(float2 p, float level) {
    float cell = exp2(level);
    float2 at = p / cell - 0.5;
    float2 i = floor(at);
    float2 f = at - i;
    float2 g = 1.0 - f;
    float2 w0 = g * g * g / 6.0;
    float2 w1 = (4.0 + f * f * (3.0 * f - 6.0)) / 6.0;
    float2 w3 = f * f * f / 6.0;
    float2 w2 = 1.0 - w0 - w1 - w3;
    float2 low = (i - 0.5 + w1 / (w0 + w1)) * cell;
    float2 high = (i + 1.5 + w3 / (w2 + w3)) * cell;
    float2 l = w0 + w1;
    float2 h = w2 + w3;
    return l.y * (l.x * seen_at(low, level) + h.x * seen_at(float2(high.x, low.y), level))
        + h.y * (l.x * seen_at(float2(low.x, high.y), level) + h.x * seen_at(high, level));
}

// How far a lens moves what is seen through it, as a share of its strength: like a quarter circle, all of it
// at the edge, falling steeply, and nothing where the rim ends.
float fall(float depth, float width) {
    float q = saturate(depth / max(width, 0.001));
    return 1.0 - sqrt(q * (2.0 - q));
}

// Half the area under a Gaussian bell, from a distance on.
float beyond(float distance, float blur) {
    return 1.0 / (1.0 + exp(min(1.702 * distance / blur, 60.0)));
}

float4 glass_fragment(GlassFragmentInput input): SV_Target {
    float2 p = input.position.xy - input.box.xy;
    float2 half_size = input.box.zw;
    float radius = input.shape.x;
    float scale = input.shape.y;
    bool dark = input.shape.z > 0.5;
    float opacity = input.shape.w;

    Outline o = outline_at(p, half_size, radius);
    float cover = saturate(0.5 - o.distance);

    // Around it: a soft shadow, and a line one pixel of the screen wide that keeps the pane apart from a page
    // as light as itself.
    float below = outline_at(p - float2(0.0, input.shade.z), half_size, radius).distance;
    float shadow = input.shade.x * beyond(below, input.shade.y);
    float hair = input.shade.w * (saturate(1.5 - o.distance) - cover) * lerp(0.6, 1.0, abs(o.normal.x));
    float around = 1.0 - (1.0 - shadow) * (1.0 - hair);
    if (cover <= 0.0) {
        return float4(0.0, 0.0, 0.0, around * opacity);
    }

    float depth = max(-o.distance, 0.0);
    float2 here = input.position.xy - origin;

    // The lens. Large panes lean towards their middle, or their corners would show a crease.
    float2 inward = normalize(p * float2(1.0, half_size.x / half_size.y) + float2(1e-4, 0.0));
    float2 bend = normalize(lerp(o.bend, inward, input.lens.z));
    float width = input.lens.x;
    // It is strong only when the pane has fully arrived.
    float strength = input.lens.y * opacity;
    float pull = strength * fall(depth, width);
    float landed = depth + pull;
    float blur = depth < scale
        ? lerp(input.blur.z, input.blur.y, depth / scale)
        : lerp(input.blur.y, input.blur.x, saturate((landed - scale) / max(input.lens.w - scale, 1.0)));
    // Where the rim squeezes many pixels into one, they have to be averaged, or it glitters while one scrolls.
    float q = clamp(depth / max(width, 0.001), 0.004, 1.0);
    float squeeze = abs(1.0 - strength / max(width, 0.001) * (1.0 - q) / sqrt(q * (2.0 - q)));
    blur = max(blur, 0.32 * (max(squeeze, 1.0) - 1.0));
    float3 colour = seen_at(here - bend * pull, level_of(blur));

    // The wide blur, not bent: first where it is calmer for text, then for a share of everything.
    float3 wide = seen_softly(here, level_of(input.blur.w));
    colour = lerp(colour, dark ? min(colour, wide) : max(colour, wide), 0.9);
    colour = lerp(colour, wide, input.edge.w);

    // The last pixel shows a little of what lies just outside.
    float brink = input.edge.z * saturate(1.0 - depth / scale) * opacity;
    if (brink > 0.0) {
        float3 outside = seen_at(here + bend * input.edge.y * fall(depth, input.edge.x), level_of(input.blur.z));
        colour = lerp(colour, outside, brink);
    }

    // Brightness is squeezed into the range of the glass, colour is kept and strengthened, and a veil of the
    // surface's own colour lies over it.
    float is = light_of(colour);
    colour *= 1.0 - is * (1.0 - input.tone.w);
    is = light_of(colour);
    colour = input.tone.x + (input.tone.y - input.tone.x) * is + input.tone.z * (colour - is);
    colour = lerp(saturate(colour), input.veil.rgb, input.veil.a);

    // Colour from around a large pane spills onto it, most where light glass is light and dark glass is dark.
    if (input.spill.z > 0.0) {
        float3 spilt = seen_softly(here + bend * input.spill.x * fall(depth, input.spill.x), level_of(input.spill.y));
        float its = light_of(spilt);
        is = light_of(colour);
        float weight = dark ? 1.0 - is : is;
        weight *= weight;
        spilt = dark ? 0.125 + 0.375 * its + (spilt - its) : 0.9 + 0.1 * its + 1.2 * (spilt - its);
        colour = lerp(colour, saturate(spilt), input.spill.z * weight * weight);
    }

    // Text stands on the glass, so what shines through may not come close to the colour of text. Around the
    // limit the surface's own colour sets in softly.
    float limit = abs(input.spill.w);
    if (limit > 0.0) {
        is = light_of(colour);
        float own = light_of(input.veil.rgb);
        float over = dark ? is - limit : limit - is;
        over = 0.5 * (over + sqrt(over * over + 0.0016));
        colour = lerp(colour, input.veil.rgb, saturate(over / max(abs(own - is), 0.001)));
    }

    // Light from above and its reflection below, on a rim one pixel of the interface wide, with a faint glow
    // behind it. It makes the glass lighter; it is no line painted on it.
    float facing = saturate((abs(o.normal.y) - 0.174) / 0.826);
    float lit = input.light.z + facing * ((o.normal.y < 0.0 ? input.light.x : input.light.y) - input.light.z);
    float rim = saturate(scale + 0.5 - depth) * (1.0 - 0.55 * saturate(depth / scale));
    float glow = input.light.w * exp(-depth / (2.6 * scale)) * (0.45 + 0.55 * facing);
    colour += lit * rim + glow;

    // Half a step of noise that does not move, against bands in soft gradients.
    float noise = frac(52.9829189 * frac(dot(input.position.xy, float2(0.06711056, 0.00583715)))) - 0.5;
    colour = saturate(colour + noise / 255.0);

    float alpha = cover + (1.0 - cover) * around;
    return float4(colour * cover / alpha, alpha * opacity);
}
