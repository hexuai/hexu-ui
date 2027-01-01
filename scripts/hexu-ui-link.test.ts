import { expect, test } from "bun:test";
import { addressesOf, choose, isHexuUiOutput, scriptOf, sectionsOf } from "./hexu-ui-link.ts";

const map = `             VMA              LMA     Size Align Out     In      Symbol
          1000             1000     9010     8 .rodata
          1000             1000     9000     1         a.o:(.rodata..Lanon.font.1)
          a000             a000       10     1         a.o:(.rodata..Lanon.word.2)
          a010             a010     9000     1         <internal>:(.rodata.str1.1)
         20000            20000       40    16 .text
         20000            20000       10    16         a.o:(.text.first)
         20000            20000       10     1                 first
         20010            20010       10    16         a.o:(.text.unlikely.second.llvm.42)
         20010            20010       10     1                 second
         20010            20010       10     1                 same as second
         20020            20020       10    16         a.o:(.text.third)
         20020            20020       10     1                 third
         20030            20030       10    16         c.o:(.text)
         20030            20030       10     1                 fourth
`;
const symbols = `0000000000020000 T first
0000000000020010 t second.llvm.42
0000000000020010 T merged_with_second
0000000000020020 T third
0000000000020030 T fourth
`;

test("functions of the start are found by their address", () => {
  const found = addressesOf(symbols, new Set(["second", "fourth", "gone"]));
  expect([...found]).toEqual([0x20010, 0x20030]);
  expect([...addressesOf(symbols, new Set(["merged_with_second"]))]).toEqual([0x20010]);
});

test("the script names what a start runs, and large constants apart from joined ones", () => {
  const script = scriptOf(choose(sectionsOf(map), new Set([0x20010, 0x20030])));
  expect(script).toBe(`SECTIONS {
  .rodata.large : {
    *(".rodata..Lanon.font.1")
  }
} INSERT BEFORE .rodata;
SECTIONS {
  .text.start : {
    *(".text.unlikely.second.llvm.42")
  }
} INSERT BEFORE .text;
`);
});

test("matches Cargo's underscored hexu_ui deps binary as well as hexu-ui", () => {
  expect(isHexuUiOutput("target/x86_64-unknown-linux-gnu/release/deps/hexu_ui-0123456789abcdef")).toBe(true);
  expect(isHexuUiOutput("target/x86_64-unknown-linux-gnu/release/hexu-ui")).toBe(true);
  expect(isHexuUiOutput("target/release/deps/hexu-ui-deadbeef")).toBe(true);
  expect(isHexuUiOutput("target/release/build/hexu-ui-1234abcd/build_script_build-abcdef")).toBe(false);
  expect(isHexuUiOutput("target/release/deps/libhexu_ui-abcdef.rlib")).toBe(false);
});
