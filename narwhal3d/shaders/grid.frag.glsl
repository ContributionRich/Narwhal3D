
float intervalCoverage(float center, float footprint, float lo, float hi)
{
    float a = max(center - 0.5 * footprint, lo);
    float b = min(center + 0.5 * footprint, hi);
    return clamp((b - a) / footprint, 0.0, 1.0);
}

float densityFade(float footprint, float period)
{
    return 1.0 - smoothstep(0.25, 0.5, footprint / period);
}

/* Integral of a periodic pulse train. Clamp the integration domain to the
 * first/last REAL line, not to a rounded-up major grid extent. */
float pulseIntegral(float x, float period, float halfWidth)
{
    float cell = floor(x / period + 0.5);
    return cell * (2.0 * halfWidth)
         + clamp(x - cell * period + halfWidth, 0.0, 2.0 * halfWidth);
}

float latticeCoverage(float x, float footprint, float halfWidth,
                      float period, float lastLine)
{
    float lo = max(x - 0.5 * footprint, -lastLine - halfWidth);
    float hi = min(x + 0.5 * footprint, lastLine + halfWidth);
    float covered = max(0.0, pulseIntegral(hi, period, halfWidth)
                           - pulseIntegral(lo, period, halfWidth)) / footprint;
    /* Zero belongs to the split axes, even when no colored axes are shown. */
    float zero = intervalCoverage(x, footprint, -halfWidth, halfWidth);
    return clamp(covered - zero, 0.0, 1.0);
}

vec3 targetColor(vec3 c)
{
    if (!srgbTarget) { return c; }
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)),
               step(vec3(0.04045), c));
}

vec3 blendInk(vec3 line)
{
    /* Convert BOTH colors first, never gamma-convert a ratio/difference. */
    vec3 bg = targetColor(backgroundColor);
    vec3 fg = targetColor(line);
    if (multiplyBlend) {
        return min(vec3(1.0), fg / max(bg, vec3(1e-20)));
    }
    return max(vec3(0.0), fg - bg);
}

void main()
{
    /* Derivatives precede discard and use the unwrapped, perspective-correct
     * coordinates: fract derivatives would spike at every line. L1 is a
     * conservative pixel box; L2 keeps stroke width independent of rotation. */
    vec2 q = planeCoord / gridParams.x;
    vec2 footprint = max(fwidth(q), vec2(1e-8));
    vec2 dx = dFdx(q), dy = dFdy(q);
    vec2 pixelSize = max(sqrt(dx * dx + dy * dy), vec2(1e-8));
    float n = gridParams.y;
    float every = gridParams.z;
    float lastMajor = floor(n / every) * every;
    vec2 halfWidth = min(0.5 * gridParams.w * pixelSize, vec2(0.25));
    vec2 majorHalf = min(0.5 * gridParams.w * pixelSize, vec2(0.25 * every));
    vec2 minor, majors;
    for (int i = 0; i < 2; ++i) {
        float allLines = latticeCoverage(q[i], footprint[i], halfWidth[i], 1.0, n);
        float excluded = latticeCoverage(q[i], footprint[i], halfWidth[i], every, lastMajor);
        minor[i] = max(0.0, allLines - excluded);
        /* Majors retain pixel width after minors have become too dense. */
        majors[i] = latticeCoverage(q[i], footprint[i], majorHalf[i], every, lastMajor);
    }
    minor *= vec2(densityFade(footprint.x, 1.0), densityFade(footprint.y, 1.0));
    majors *= vec2(densityFade(footprint.x, every), densityFade(footprint.y, every));
    /* Half-open split integrates to the exact origin..edge segment. The axes
     * are not periodic and must not disappear with the minor density fade. */
    vec2 axisHalf = 0.5 * gridParams.w * pixelSize;
    float uLine = intervalCoverage(q.x, footprint.x, -axisHalf.x, axisHalf.x);
    float vLine = intervalCoverage(q.y, footprint.y, -axisHalf.y, axisHalf.y);
    float posU = intervalCoverage(q.x, footprint.x, 0.0, n);
    float posV = intervalCoverage(q.y, footprint.y, 0.0, n);
    float negU = intervalCoverage(q.x, footprint.x, -n, 0.0);
    float negV = intervalCoverage(q.y, footprint.y, -n, 0.0);
    float minorCoverage = 1.0 - (1.0 - minor.x) * (1.0 - minor.y);
    float majorCoverage = 1.0 - (1.0 - majors.x) * (1.0 - majors.y);
    float xCoverage = vLine * posU;
    float yCoverage = uLine * posV;
    float originCoverage = 1.0 - (1.0 - vLine * (negU + (showAxes ? 0.0 : posU)))
                                * (1.0 - uLine * (negV + (showAxes ? 0.0 : posV)));
    majorCoverage = 1.0 - (1.0 - majorCoverage) * (1.0 - originCoverage);
    vec3 neutral = multiplyBlend ? vec3(1.0) : vec3(0.0);
    vec3 ink = neutral;
    if (showGrid) {
        ink = mix(ink, blendInk(minorColor), minorCoverage);
        ink = mix(ink, blendInk(majorColor), majorCoverage);
    }
    if (showAxes) {
        ink = mix(ink, blendInk(xAxisColor), xCoverage);
        ink = mix(ink, blendInk(yAxisColor), yCoverage);
    }
    if (any(greaterThan(abs(planeCoord), vec2(gridParams.x * n)))) { discard; }
    /* Coverage belongs in RGB: MULTIPLY/ADDITIVE have neutral 1/0, not alpha. */
    fragColor = vec4(ink, 1.0);
}
