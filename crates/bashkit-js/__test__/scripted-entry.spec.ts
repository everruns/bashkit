// ScriptedTool lives in @everruns/bashkit/scripted; the root
// doesn't export it.
import test from "ava";
import { ScriptedTool } from "../scripted.js";
import * as root from "../wrapper.js";

test("scripted entry: ScriptedTool runs registered tools", async (t) => {
  const tool = new ScriptedTool({ name: "api" });
  tool.addTool("greet", "Greet user", (params) => `hi ${params.name}\n`);
  const result = await tool.execute("greet --name ada");
  t.is(result.stdout, "hi ada\n");
});

test("root entry: no ScriptedTool", (t) => {
  t.false("ScriptedTool" in root);
});

test("scripted entry: BashError is the shared root class", async (t) => {
  const tool = new ScriptedTool({ name: "api" });
  const error = await t.throwsAsync(() => tool.executeOrThrow("exit 3"));
  t.true(error instanceof root.BashError);
});
