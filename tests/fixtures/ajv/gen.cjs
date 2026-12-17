// Ajv 8.18.0 oracle for CometixCode's StructuredOutput port.
// Mirrors CC tools/SyntheticOutputTool/SyntheticOutputTool.ts:127-162:
// new Ajv({ allErrors: true }); validateSchema → errorsText; compile; then
// call(input) → "Output does not match required schema: <path|root>: <msg>, …".
// usage: node gen.cjs <ajv-dir> <cases.json>  (bun works the same)
const Ajv = require(process.argv[2]);
const cases = require(process.argv[3]);

function build(schema) {
  const warnings = [];
  const ajv = new Ajv({
    allErrors: true,
    logger: { log() {}, warn: (...a) => warnings.push(a.join(" ")), error() {} },
  });
  try {
    if (!ajv.validateSchema(schema)) {
      return { build: { error: ajv.errorsText(ajv.errors) }, warnings };
    }
    const validate = ajv.compile(schema);
    return { build: "ok", validate, warnings };
  } catch (e) {
    return { build: { error: e instanceof Error ? e.message : String(e) }, warnings };
  }
}

const out = cases.map(({ name, schema, inputs = [] }) => {
  const built = build(JSON.parse(JSON.stringify(schema)));
  const results = [];
  if (built.validate) {
    for (const data of inputs) {
      try {
        if (built.validate(data)) {
          results.push({ data, result: "ok" });
        } else {
          const errors = built.validate.errors
            .map(e => `${e.instancePath || "root"}: ${e.message}`)
            .join(", ");
          results.push({ data, result: { error: `Output does not match required schema: ${errors}` } });
        }
      } catch (e) {
        results.push({ data, result: { throw: e instanceof Error ? e.message : String(e) } });
      }
    }
  }
  return { name, schema, build: built.build, inputs: results, warnings: built.warnings };
});
process.stdout.write(JSON.stringify(out, null, 2) + "\n");
