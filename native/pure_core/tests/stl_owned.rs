// Independent CPython file-format capture, seed 21021, 11 facets including
// degeneracy, signed zero and %g exponent/rounding boundaries. Expected data
// is immutable; no retired implementation is imported or shipped as an oracle.
use narwhal_pure_core::detmath::DetMath;
const COORDS: &[f64] = &[
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    0.0,
    1.0,
    0.0,
    0.0,
    -0.0,
    1e-05,
    100000000.0,
    1.234567895,
    1000000000.0,
    -0.0001,
    2.5,
    -9.876543215,
    1e-09,
    91.69732167194573,
    -10.593079457327931,
    -12.804885171947092,
    75.68534655486135,
    -16.27027287975919,
    -46.08833807450641,
    77.32062585065535,
    -90.09610283917735,
    26.49368445240563,
    27.54028910192976,
    -52.27875221780511,
    -87.37720397837192,
    -8.229628756501768,
    -55.490679824866326,
    -48.131710161488186,
    -51.22282374936091,
    32.860329740820816,
    -87.16783695092998,
    84.43880360655368,
    27.309282428688036,
    12.317573108964524,
    83.23742107499027,
    73.86645564708186,
    14.321797041595303,
    -73.8505208677424,
    17.026636213241744,
    -34.651675853008996,
    72.62981982601951,
    28.139362201373217,
    -81.78615504416562,
    15.852743948535036,
    -43.09786339257311,
    95.97889188999628,
    -58.53259726607203,
    -97.26215533660039,
    82.25009188198061,
    97.0421140853708,
    87.30644994106208,
    -87.6990621361407,
    -50.42742093276766,
    -71.2563281747363,
    5.124647652068347,
    54.434272529780344,
    10.639304428836468,
    -63.36033160223884,
    22.40284408103396,
    -77.11604336196586,
    87.2562650763443,
    -10.907529145938113,
    93.34243051776448,
    63.27360363485434,
    -39.02522115098313,
    24.387672750487923,
    -13.30187703432513,
    89.80805364118493,
    83.29210345791955,
    -89.7334703328853,
    -37.86951275533603,
    87.3790261185502,
    43.73853503609746,
    -11.822073840706949,
    -48.033320072141606,
    -39.31056275097416,
    -52.13268461066105,
    -86.57442299849312,
    28.814026844880914,
    99.37136052474628,
    3.4100098702325283,
    93.3725462310507,
    -67.60341652531122,
    79.48905631185488,
    52.64721898899978,
];
const ASCII_GOLDEN: &[u8] = &[
    115, 111, 108, 105, 100, 32, 233, 32, 103, 111, 108, 100, 101, 110, 10, 32, 32, 102, 97, 99,
    101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 48, 32, 48, 32, 49, 10, 32, 32, 111, 117, 116,
    101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 48, 32,
    48, 32, 48, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 49, 32, 48, 32, 48, 10, 32,
    32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 48, 32, 49, 32, 48, 10, 32, 32, 101, 110, 100,
    108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99,
    101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 48, 32, 48, 32, 48, 10, 32, 32, 111, 117, 116,
    101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 48, 32,
    48, 32, 48, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 48, 32, 48, 32, 48, 10, 32,
    32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 49, 32, 48, 32, 48, 10, 32, 32, 101, 110, 100,
    108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99,
    101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 45, 49, 32, 45, 49, 46, 50, 54, 53, 52, 51, 50,
    48, 57, 101, 45, 48, 57, 32, 45, 50, 46, 52, 57, 57, 57, 57, 57, 57, 57, 101, 45, 48, 56, 10,
    32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114,
    116, 101, 120, 32, 45, 48, 32, 49, 101, 45, 48, 53, 32, 49, 48, 48, 48, 48, 48, 48, 48, 48, 10,
    32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 49, 46, 50, 51, 52, 53, 54, 55, 57, 32, 49,
    101, 43, 48, 57, 32, 45, 48, 46, 48, 48, 48, 49, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101,
    120, 32, 50, 46, 53, 32, 45, 57, 46, 56, 55, 54, 53, 52, 51, 50, 49, 32, 49, 101, 45, 48, 57,
    10, 32, 32, 101, 110, 100, 108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101,
    116, 10, 32, 32, 102, 97, 99, 101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 45, 48, 46, 56,
    54, 57, 57, 48, 52, 51, 53, 32, 48, 46, 51, 51, 53, 56, 53, 49, 56, 54, 54, 32, 48, 46, 51, 54,
    49, 50, 48, 54, 50, 51, 56, 10, 32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10,
    32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 57, 49, 46, 54, 57, 55, 51, 50, 49, 55, 32,
    45, 49, 48, 46, 53, 57, 51, 48, 55, 57, 53, 32, 45, 49, 50, 46, 56, 48, 52, 56, 56, 53, 50, 10,
    32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 55, 53, 46, 54, 56, 53, 51, 52, 54, 54, 32,
    45, 49, 54, 46, 50, 55, 48, 50, 55, 50, 57, 32, 45, 52, 54, 46, 48, 56, 56, 51, 51, 56, 49, 10,
    32, 32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 55, 55, 46, 51, 50, 48, 54, 50, 53, 57, 32,
    45, 57, 48, 46, 48, 57, 54, 49, 48, 50, 56, 32, 50, 54, 46, 52, 57, 51, 54, 56, 52, 53, 10, 32,
    32, 101, 110, 100, 108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10,
    32, 32, 102, 97, 99, 101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 45, 48, 46, 53, 57, 52, 57,
    49, 57, 51, 55, 55, 32, 45, 48, 46, 53, 52, 56, 57, 50, 50, 54, 53, 32, 45, 48, 46, 53, 56, 55,
    49, 53, 56, 50, 57, 49, 10, 32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32,
    32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 50, 55, 46, 53, 52, 48, 50, 56, 57, 49, 32, 45,
    53, 50, 46, 50, 55, 56, 55, 53, 50, 50, 32, 45, 56, 55, 46, 51, 55, 55, 50, 48, 52, 10, 32, 32,
    32, 32, 118, 101, 114, 116, 101, 120, 32, 45, 56, 46, 50, 50, 57, 54, 50, 56, 55, 54, 32, 45,
    53, 53, 46, 52, 57, 48, 54, 55, 57, 56, 32, 45, 52, 56, 46, 49, 51, 49, 55, 49, 48, 50, 10, 32,
    32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 45, 53, 49, 46, 50, 50, 50, 56, 50, 51, 55, 32,
    51, 50, 46, 56, 54, 48, 51, 50, 57, 55, 32, 45, 56, 55, 46, 49, 54, 55, 56, 51, 55, 10, 32, 32,
    101, 110, 100, 108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32,
    32, 102, 97, 99, 101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 45, 48, 46, 50, 56, 49, 50, 51,
    55, 57, 57, 52, 32, 45, 48, 46, 48, 52, 56, 53, 49, 53, 52, 57, 56, 51, 32, 48, 46, 57, 53, 56,
    52, 49, 48, 56, 57, 50, 10, 32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32,
    32, 32, 32, 118, 101, 114, 116, 101, 120, 32, 56, 52, 46, 52, 51, 56, 56, 48, 51, 54, 32, 50,
    55, 46, 51, 48, 57, 50, 56, 50, 52, 32, 49, 50, 46, 51, 49, 55, 53, 55, 51, 49, 10, 32, 32, 32,
    32, 118, 101, 114, 116, 101, 120, 32, 56, 51, 46, 50, 51, 55, 52, 50, 49, 49, 32, 55, 51, 46,
    56, 54, 54, 52, 53, 53, 54, 32, 49, 52, 46, 51, 50, 49, 55, 57, 55, 10, 32, 32, 32, 32, 118,
    101, 114, 116, 101, 120, 32, 45, 55, 51, 46, 56, 53, 48, 53, 50, 48, 57, 32, 49, 55, 46, 48,
    50, 54, 54, 51, 54, 50, 32, 45, 51, 52, 46, 54, 53, 49, 54, 55, 53, 57, 10, 32, 32, 101, 110,
    100, 108, 111, 111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97,
    99, 101, 116, 32, 110, 111, 114, 109, 97, 108, 32, 48, 46, 53, 57, 57, 48, 50, 50, 53, 51, 53,
    32, 45, 48, 46, 55, 57, 48, 56, 50, 50, 48, 56, 32, 45, 48, 46, 49, 50, 53, 53, 56, 56, 51, 55,
    51, 10, 32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101,
    114, 116, 101, 120, 32, 55, 50, 46, 54, 50, 57, 56, 49, 57, 56, 32, 50, 56, 46, 49, 51, 57, 51,
    54, 50, 50, 32, 45, 56, 49, 46, 55, 56, 54, 49, 53, 53, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 49, 53, 46, 56, 53, 50, 55, 52, 51, 57, 32, 45, 52, 51, 46, 48, 57, 55, 56, 54,
    51, 52, 32, 57, 53, 46, 57, 55, 56, 56, 57, 49, 57, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 45, 53, 56, 46, 53, 51, 50, 53, 57, 55, 51, 32, 45, 57, 55, 46, 50, 54, 50, 49,
    53, 53, 51, 32, 56, 50, 46, 50, 53, 48, 48, 57, 49, 57, 10, 32, 32, 101, 110, 100, 108, 111,
    111, 112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99, 101, 116,
    32, 110, 111, 114, 109, 97, 108, 32, 48, 46, 53, 56, 48, 56, 53, 57, 49, 48, 57, 32, 45, 48,
    46, 48, 54, 53, 50, 51, 48, 53, 54, 53, 54, 32, 48, 46, 56, 49, 49, 51, 56, 54, 50, 54, 51, 10,
    32, 32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114,
    116, 101, 120, 32, 57, 55, 46, 48, 52, 50, 49, 49, 52, 49, 32, 56, 55, 46, 51, 48, 54, 52, 52,
    57, 57, 32, 45, 56, 55, 46, 54, 57, 57, 48, 54, 50, 49, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 45, 53, 48, 46, 52, 50, 55, 52, 50, 48, 57, 32, 45, 55, 49, 46, 50, 53, 54, 51,
    50, 56, 50, 32, 53, 46, 49, 50, 52, 54, 52, 55, 54, 53, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 53, 52, 46, 52, 51, 52, 50, 55, 50, 53, 32, 49, 48, 46, 54, 51, 57, 51, 48, 52,
    52, 32, 45, 54, 51, 46, 51, 54, 48, 51, 51, 49, 54, 10, 32, 32, 101, 110, 100, 108, 111, 111,
    112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99, 101, 116, 32,
    110, 111, 114, 109, 97, 108, 32, 45, 48, 46, 56, 57, 52, 56, 57, 57, 50, 48, 50, 32, 45, 48,
    46, 49, 49, 52, 49, 56, 48, 48, 56, 50, 32, 48, 46, 52, 51, 49, 52, 49, 52, 51, 51, 52, 10, 32,
    32, 111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 50, 50, 46, 52, 48, 50, 56, 52, 52, 49, 32, 45, 55, 55, 46, 49, 49, 54, 48, 52,
    51, 52, 32, 56, 55, 46, 50, 53, 54, 50, 54, 53, 49, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 45, 49, 48, 46, 57, 48, 55, 53, 50, 57, 49, 32, 57, 51, 46, 51, 52, 50, 52, 51,
    48, 53, 32, 54, 51, 46, 50, 55, 51, 54, 48, 51, 54, 10, 32, 32, 32, 32, 118, 101, 114, 116,
    101, 120, 32, 45, 51, 57, 46, 48, 50, 53, 50, 50, 49, 50, 32, 50, 52, 46, 51, 56, 55, 54, 55,
    50, 56, 32, 45, 49, 51, 46, 51, 48, 49, 56, 55, 55, 10, 32, 32, 101, 110, 100, 108, 111, 111,
    112, 10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99, 101, 116, 32,
    110, 111, 114, 109, 97, 108, 32, 48, 46, 54, 57, 48, 48, 50, 52, 50, 50, 49, 32, 45, 48, 46,
    50, 55, 55, 51, 48, 48, 49, 51, 57, 32, 48, 46, 54, 54, 56, 53, 53, 57, 48, 53, 51, 10, 32, 32,
    111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101,
    120, 32, 56, 57, 46, 56, 48, 56, 48, 53, 51, 54, 32, 56, 51, 46, 50, 57, 50, 49, 48, 51, 53,
    32, 45, 56, 57, 46, 55, 51, 51, 52, 55, 48, 51, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101,
    120, 32, 45, 51, 55, 46, 56, 54, 57, 53, 49, 50, 56, 32, 56, 55, 46, 51, 55, 57, 48, 50, 54,
    49, 32, 52, 51, 46, 55, 51, 56, 53, 51, 53, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120,
    32, 45, 49, 49, 46, 56, 50, 50, 48, 55, 51, 56, 32, 45, 52, 56, 46, 48, 51, 51, 51, 50, 48, 49,
    32, 45, 51, 57, 46, 51, 49, 48, 53, 54, 50, 56, 10, 32, 32, 101, 110, 100, 108, 111, 111, 112,
    10, 32, 32, 101, 110, 100, 102, 97, 99, 101, 116, 10, 32, 32, 102, 97, 99, 101, 116, 32, 110,
    111, 114, 109, 97, 108, 32, 45, 48, 46, 51, 48, 51, 50, 53, 54, 53, 55, 55, 32, 45, 48, 46, 49,
    54, 50, 57, 57, 54, 52, 50, 49, 32, 48, 46, 57, 51, 56, 56, 54, 53, 48, 54, 56, 10, 32, 32,
    111, 117, 116, 101, 114, 32, 108, 111, 111, 112, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101,
    120, 32, 45, 53, 50, 46, 49, 51, 50, 54, 56, 52, 54, 32, 45, 56, 54, 46, 53, 55, 52, 52, 50,
    51, 32, 50, 56, 46, 56, 49, 52, 48, 50, 54, 56, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101,
    120, 32, 57, 57, 46, 51, 55, 49, 51, 54, 48, 53, 32, 51, 46, 52, 49, 48, 48, 48, 57, 56, 55,
    32, 57, 51, 46, 51, 55, 50, 53, 52, 54, 50, 10, 32, 32, 32, 32, 118, 101, 114, 116, 101, 120,
    32, 45, 54, 55, 46, 54, 48, 51, 52, 49, 54, 53, 32, 55, 57, 46, 52, 56, 57, 48, 53, 54, 51, 32,
    53, 50, 46, 54, 52, 55, 50, 49, 57, 10, 32, 32, 101, 110, 100, 108, 111, 111, 112, 10, 32, 32,
    101, 110, 100, 102, 97, 99, 101, 116, 10, 101, 110, 100, 115, 111, 108, 105, 100, 32, 233, 32,
    103, 111, 108, 100, 101, 110, 10,
];
const BINARY_HEX: &str = "e920676f6c64656e2020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020202020200b00000000000000000000000000803f0000000000000000000000000000803f0000000000000000000000000000803f0000000000000000000000000000000000000000000000000000000000000000000000000000000000000000803f00000000000000000000000080bf6febadb095bfd6b200000080acc5273720bcbe4c52069e3f286b6e4e17b7d1b80000204052061ec15f70893000000db25ebfc7f4ab3e06f0b83e0765b742417d29c1cfe04cc1e65e9742852982c1755a38c229a49a423431b4c211f3d3410000a34c18bf32860cbf015016bf8352dc41711d51c221c1aec28fac03c175f65dc2df8640c22ce44cc2fa700342ef55aec200006dfe8fbe30b846bd6b5a753fabe0a8426979da41c81445418f79a642a0bb93421526654177b393c28d368841519b0ac200008a59193f51734abf3d9a00be784291426a1de1418392a3c2d7a47d4136642cc231f5bf4261216ac23986c2c20c80a44200002fb3143f9a9785bd03b74f3f9015c242e79cae42eb65afc2aeb549c23d838ec21dfda340b2bc5942973a2a41fb707dc200001d1865bf3fd7e9bd57e2dc3e0639b3416a3b9ac23583ae423d852ec153afba422c187d42d4191cc2f419c3417dd454c100006da5303f49fa8dbeb0262b3fb99db3428f95a6428977b3c2627a17c210c2ae4243f42e4237273dc11f2240c2043e1dc2000072449bbe89e826be7659703fde8750c21b26adc22183e64123bec6429a3d5a40bebeba42f33487c266fa9e42c19652420000";

use narwhal_pure_core::stl::*;

fn encode(coords: &[f64], binary: bool, name: &[u8]) -> Vec<u8> {
    let count = coords.len() / 9;
    unsafe {
        let size = narwhal_pure_core_stl_size_owned(
            coords.as_ptr(),
            count,
            name.as_ptr(),
            name.len(),
            binary as u8,
        );
        assert!(size >= 0, "size={size}");
        let mut out = vec![0; size as usize];
        assert_eq!(
            narwhal_pure_core_stl_encode_owned(
                coords.as_ptr(),
                count,
                name.as_ptr(),
                name.len(),
                binary as u8,
                out.as_mut_ptr(),
                out.len()
            ),
            0
        );
        out
    }
}
fn size(data: &[u8], mode: u8) -> (i64, [i64; 3]) {
    let mut diagnostic = [0; 3];
    let n = unsafe {
        narwhal_pure_core_stl_file_size(data.as_ptr(), data.len(), mode, diagnostic.as_mut_ptr())
    };
    (n, diagnostic)
}
fn decode(data: &[u8], mode: u8) -> Vec<f64> {
    let (n, diag) = size(data, mode);
    assert!(n >= 0, "{diag:?}");
    let mut out = vec![0.; n as usize];
    assert_eq!(
        unsafe {
            narwhal_pure_core_stl_file_decode(
                data.as_ptr(),
                data.len(),
                mode,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        0
    );
    out
}

#[test]
fn stl_owned_independent_ascii_and_binary_capture() {
    assert_eq!(encode(COORDS, false, b"\xe9 golden"), ASCII_GOLDEN);
    let binary: Vec<u8> = BINARY_HEX
        .as_bytes()
        .chunks_exact(2)
        .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
        .collect();
    assert_eq!(encode(COORDS, true, b"\xe9 golden"), binary);
    let got = decode(&binary, 0);
    for (a, b) in got.iter().zip(COORDS) {
        assert_eq!(*a, *b as f32 as f64);
    }
    let got = decode(ASCII_GOLDEN, 0);
    for (a, b) in got.iter().zip(COORDS) {
        assert!((a - b).abs() <= 1e-8 * b.abs().max(1.));
    }
}

#[test]
fn stl_owned_float32_binary_but_full_float64_ascii() {
    let coords = [1e100, 0., 0., 0., 1., 0., 0., 0., 0.];
    let data = encode(&coords, false, b"large");
    assert!(data.windows(6).any(|s| s == b"1e+100"));
    assert_eq!(decode(&data, 0), coords);
    assert_eq!(
        unsafe { narwhal_pure_core_stl_size_owned(coords.as_ptr(), 1, b"x".as_ptr(), 1, 1) },
        -2
    );
    let mut out = [0xa5; 134];
    assert_eq!(
        unsafe {
            narwhal_pure_core_stl_encode_owned(
                coords.as_ptr(),
                1,
                b"x".as_ptr(),
                1,
                1,
                out.as_mut_ptr(),
                out.len(),
            )
        },
        -2
    );
    assert_eq!(out, [0xa5; 134]);
}

#[test]
fn stl_owned_nonfinite_is_file_data_never_safe_welded_geometry() {
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let coords = [value, 0., 0., 1., 0., 0., 0., 1., 0.];
        for binary in [true, false] {
            let data = encode(&coords, binary, b"nonfinite");
            let got = decode(&data, 0);
            assert!(if value.is_nan() {
                got[0].is_nan()
            } else {
                got[0] == value
            });
            let mut vertices = [0.; 9];
            let mut indices = [0; 3];
            let (mut nv, mut nf) = (-1, -1);
            let rc = unsafe {
                narwhal_pure_core_stl_mesh_decode(
                    data.as_ptr(),
                    data.len(),
                    vertices.as_mut_ptr(),
                    3,
                    indices.as_mut_ptr(),
                    3,
                    &mut nv,
                    &mut nf,
                )
            };
            assert_ne!(rc, 0, "nonfinite data must not become welded mesh geometry");
        }
    }
}

fn body(token: &[u8]) -> Vec<u8> {
    let mut data = b"solid test\nfacet\nvertex ".to_vec();
    data.extend_from_slice(token);
    data.extend_from_slice(b" 0 0 ignored\nvertex 0 1 0\nvertex 0 0 1\nendfacet\nendsolid test\n");
    data
}

#[test]
fn stl_owned_python_float_grammar() {
    for (token, value) in [
        ("1_0", 10.),
        ("1_2.3_4e+0_2", 1234.),
        ("+.1", 0.1),
        ("1.", 1.),
        ("-1e-999", -0.),
        ("1e9999", f64::INFINITY),
        ("+Infinity", f64::INFINITY),
        ("-INF", f64::NEG_INFINITY),
    ] {
        assert_eq!(decode(&body(token.as_bytes()), 0)[0], value, "{token}");
    }
    for token in ["NaN", "-nan", "+NAN"] {
        assert!(decode(&body(token.as_bytes()), 0)[0].is_nan());
    }
    for token in [
        "1__0", "_1", "1_", "1_.0", "1._0", "1e_1", "1_e1", ".", "1e", "nan(1)", "0x1p0", "++1",
        "infinite",
    ] {
        let data = body(token.as_bytes());
        let (n, diag) = size(&data, 0);
        assert_eq!(n, -16, "{token}");
        assert_eq!(
            &data[diag[1] as usize..(diag[1] + diag[2]) as usize],
            token.as_bytes()
        );
    }
    assert_eq!(size(&body(b"\xb2"), 0).0, -16); // Latin-1 superscript is not a decimal digit.
}

#[test]
fn stl_owned_latin1_whitespace_lines_and_legacy_trailing_text() {
    for space in [b'\t', b' ', 0xa0, 0x1f] {
        let data = b"facet\nvertex@1 0 0 extra\nvertex 0 1 0\nvertex 0 0 1\nendfacet"
            .iter()
            .map(|b| if *b == b'@' { space } else { *b })
            .collect::<Vec<_>>();
        assert_eq!(decode(&data, 2)[0], 1.);
    }
    for newline in [b'\n', b'\r', 0x0b, 0x0c, 0x1c, 0x1d, 0x1e, 0x85] {
        let data = body(b"1_0")
            .iter()
            .map(|b| if *b == b'\n' { newline } else { *b })
            .collect::<Vec<_>>();
        assert_eq!(decode(&data, 2)[0], 10.);
    }
    let data = b"facet\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendfacet\nendsolid\nfacet\nvertex 2 0 0\nvertex 0 2 0\nvertex 0 0 2\nendfacet";
    assert_eq!(size(data, 2).0, 18); // legacy ignores endsolid, not a stop marker
}

#[test]
fn stl_owned_malformed_facet_diagnostics() {
    for (data, error, arg) in [
        (&b"facet\nfacet"[..], -10, 0),
        (&b"facet"[..], -10, 0),
        (&b"vertex 0 0 0"[..], -11, 0),
        (
            &b"facet\nvertex 0 0 0\nvertex 0 0 0\nvertex 0 0 0\nvertex 0 0 0"[..],
            -12,
            0,
        ),
        (&b"facet\nvertex invalid 0"[..], -13, 0),
        (&b"endfacet"[..], -14, 0),
        (&b"facet\nendfacet"[..], -15, 0),
        (&b"facet\nvertex 0 0 0\nvertex 0 0 0\nendfacet"[..], -15, 2),
    ] {
        let (n, diag) = size(data, 2);
        assert_eq!(n, error, "{data:?}");
        assert_eq!(diag[1], arg);
    }
}

#[test]
fn stl_owned_binary_truncation_and_legacy_dialect() {
    let data = encode(&COORDS[..9], true, b"x");
    assert_eq!(size(&data[..80], 1), (-20, [-20, 0, 0]));
    assert_eq!(size(&data[..133], 1), (-21, [-21, 1, 134]));
    let mut solid = data.clone();
    solid[..5].copy_from_slice(b"solid");
    assert_eq!(size(&solid, 0).0, 0); // exact legacy file API detection
    assert_eq!(decode(&solid, 1), COORDS[..9]);
    for prefix in [b"\x0bsolid".as_slice(), b"solidarity", b" \t\r\nsolid"] {
        assert_eq!(size(prefix, 0).0, 0);
    }
    assert_eq!(size(b"SOLID", 0).0, -20); // case-sensitive
    assert_eq!(size(b"\xa0solid", 0).0, -20); // bytes.lstrip, not str.strip
}

#[test]
fn stl_owned_checked_spans_and_exact_output_capacities() {
    let data = encode(&COORDS[..9], true, b"x");
    let mut diag = [0; 3];
    unsafe {
        assert_eq!(
            narwhal_pure_core_stl_file_size(std::ptr::null(), 1, 0, diag.as_mut_ptr()),
            -1
        );
        assert_eq!(
            narwhal_pure_core_stl_file_size(data.as_ptr(), usize::MAX, 0, diag.as_mut_ptr()),
            -1
        );
        assert_eq!(
            narwhal_pure_core_stl_file_size(data.as_ptr(), data.len(), 0, std::ptr::null_mut()),
            -1
        );
        assert_eq!(
            narwhal_pure_core_stl_file_size(data.as_ptr(), data.len(), 4, diag.as_mut_ptr()),
            -2
        );
        let mut out = [77.; 10];
        assert_eq!(
            narwhal_pure_core_stl_file_decode(data.as_ptr(), data.len(), 0, out.as_mut_ptr(), 8),
            -3
        );
        assert_eq!(out, [77.; 10]);
        assert_eq!(
            narwhal_pure_core_stl_file_decode(data.as_ptr(), data.len(), 0, out.as_mut_ptr(), 10),
            -3
        );
        assert_eq!(out, [77.; 10]);
        assert_eq!(
            narwhal_pure_core_stl_file_decode(
                data.as_ptr(),
                data.len(),
                0,
                std::ptr::null_mut(),
                9
            ),
            -1
        );
    }
}

#[test]
fn stl_owned_normal_helper_is_float64_not_float32() {
    let coords = [0., 0., 0., 1., 1., 0., 0., 1., 1.];
    let mut n = [0.; 3];
    assert_eq!(
        unsafe { narwhal_pure_core_stl_normal(coords.as_ptr(), n.as_mut_ptr()) },
        0
    );
    let value = 1. / 3f64.dpowf(0.5);
    assert_eq!(n, [value, -value, value]);
    assert_ne!(n[0], n[0] as f32 as f64);
}

#[test]
fn stl_owned_ascii_capacity_is_exact_and_never_partial() {
    let data = encode(&COORDS[..9], false, b"capacity");
    for capacity in [data.len() - 1, data.len() + 1] {
        let mut out = vec![0xa5; capacity];
        let rc = unsafe {
            narwhal_pure_core_stl_encode_owned(
                COORDS.as_ptr(),
                1,
                b"capacity".as_ptr(),
                8,
                0,
                out.as_mut_ptr(),
                out.len(),
            )
        };
        assert_eq!(rc, -3);
        assert!(out.iter().all(|b| *b == 0xa5));
    }
}

#[test]
fn test_21_finite_f32_overflow_and_import_mesh_nonfinite_refusal() {
    // Binary encoder refuses any finite f64 that overflows f32 while accepting f32::MAX.
    for overflow_value in [1e100, 3.5e38] {
        let coords = [overflow_value, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
        assert_eq!(
            unsafe { narwhal_pure_core_stl_size_owned(coords.as_ptr(), 1, b"x".as_ptr(), 1, 1) },
            -2
        );
        let mut out = [0x5au8; 134];
        assert_eq!(
            unsafe {
                narwhal_pure_core_stl_encode_owned(
                    coords.as_ptr(),
                    1,
                    b"x".as_ptr(),
                    1,
                    1,
                    out.as_mut_ptr(),
                    out.len(),
                )
            },
            -2
        );
        assert_eq!(out, [0x5au8; 134]);
    }
    let max_ok = [f32::MAX as f64, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    assert_eq!(
        unsafe { narwhal_pure_core_stl_size_owned(max_ok.as_ptr(), 1, b"x".as_ptr(), 1, 1) },
        134
    );

    // Validated import boundary rejects nonfinite (reason=1) and f32-overflow (reason=2)
    // with exact -30 diagnostics and publishes no vertices or faces.
    let cases: &[(Vec<u8>, i64)] = &[
        (
            encode(
                &[f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                true,
                b"nan",
            ),
            1,
        ),
        (
            encode(
                &[f64::INFINITY, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0],
                true,
                b"inf",
            ),
            1,
        ),
        (
            encode(
                &[1e100, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0],
                false,
                b"overflow",
            ),
            2,
        ),
    ];
    for (data, expected_reason) in cases {
        let mut vertices = [77.0f64; 9];
        let mut indices = [99u32; 3];
        let (mut nv, mut nf) = (-1i64, -1i64);
        let mut diag = [0i64; 3];
        let rc = unsafe {
            narwhal_pure_core_stl_import_mesh_decode(
                data.as_ptr(),
                data.len(),
                vertices.as_mut_ptr(),
                3,
                indices.as_mut_ptr(),
                3,
                &mut nv,
                &mut nf,
                diag.as_mut_ptr(),
            )
        };
        assert_eq!(rc, -30);
        assert_eq!(diag, [-30, 0, *expected_reason]);
        assert_eq!((nv, nf), (-1, -1));
        assert_eq!(vertices, [77.0; 9]);
        assert_eq!(indices, [99; 3]);
    }
}
