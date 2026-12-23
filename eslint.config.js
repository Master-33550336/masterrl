import js from '@eslint/js';
import { defineConfig } from 'eslint/config';
import jsxA11y from 'eslint-plugin-jsx-a11y';
import reactHooks from 'eslint-plugin-react-hooks';
import globals from 'globals';
import tseslint from 'typescript-eslint';

// Renderer code must call the core through `@mrl/api-client`, never a hand-written fetch.
const noRawApiFetch = {
  'no-restricted-syntax': [
    'error',
    ...[
      "CallExpression[callee.name='fetch'][arguments.0.value=/^\\/api/]",
      "CallExpression[callee.property.name='fetch'][arguments.0.value=/^\\/api/]",
      "CallExpression[callee.name='fetch'][arguments.0.quasis.0.value.raw=/^\\/api/]",
      "CallExpression[callee.property.name='fetch'][arguments.0.quasis.0.value.raw=/^\\/api/]",
    ].map((selector) => ({
      selector,
      message: "Use the @mrl/api-client hooks instead of fetch('/api…').",
    })),
  ],
};

// Pages show canonical states with `StateChip`/`stateLabel` from @mrl/ui, not their own word
// maps (Doc 21 §4), so one state reads the same everywhere. A map is spotted by two keys of
// the same state machine.
// ponytail: add PENDING_APPROVAL+ENABLED once engines/install/Install.tsx uses StateChip.
const localStateMaps = [
  ['QUEUED', 'RUNNING'],
  ['COMMITTED', 'CORRUPT'],
  ['DRAFT', 'PUBLISHED'],
  ['ONLINE', 'OFFLINE'],
].map(([a, b]) => ({
  selector: `ObjectExpression:has(> Property[key.name='${a}']):has(> Property[key.name='${b}'])`,
  message: 'Show states with StateChip or stateLabel from @mrl/ui, not a local word map.',
}));

export default defineConfig(
  { ignores: ['**/dist/**', '**/release/**', '**/test-results/**', '**/playwright-report/**'] },
  js.configs.recommended,
  tseslint.configs.strictTypeChecked,
  {
    languageOptions: {
      parserOptions: { projectService: true, tsconfigRootDir: import.meta.dirname },
    },
    rules: {
      '@typescript-eslint/no-explicit-any': 'error',
      '@typescript-eslint/restrict-template-expressions': ['error', { allowNumber: true }],
    },
  },
  { files: ['**/*.js'], ...tseslint.configs.disableTypeChecked },
  { files: ['**/*.js'], languageOptions: { globals: globals.node } },
  {
    files: ['apps/web/**/*.{ts,tsx}', 'packages/ui/**/*.{ts,tsx}'],
    plugins: { 'react-hooks': reactHooks, 'jsx-a11y': jsxA11y },
    languageOptions: { ...jsxA11y.flatConfigs.strict.languageOptions, globals: globals.browser },
    rules: {
      ...reactHooks.configs.flat['recommended-latest'].rules,
      ...jsxA11y.flatConfigs.strict.rules,
      ...noRawApiFetch,
    },
  },
  {
    files: ['apps/web/**/*.{ts,tsx}'],
    ignores: ['apps/web/src/mocks/**', '**/*.test.{ts,tsx}'],
    rules: {
      'no-restricted-syntax': [...noRawApiFetch['no-restricted-syntax'], ...localStateMaps],
    },
  },
  {
    files: ['apps/desktop/**/*.ts', '**/vite.config.ts', '**/playwright.config.ts'],
    languageOptions: { globals: globals.node },
  },
);
