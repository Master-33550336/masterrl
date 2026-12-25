import { readFileSync } from 'node:fs';
import { test, expect } from '../../../../apps/desktop/node_modules/@playwright/test/index.mjs';

// The main flow through the web app against `just demo`: a real solo core, one CPU agent and
// the seeded demo project. Any API answer of 400 or more fails the test, so screens that
// disagree with the core show up here.
const demo = JSON.parse(
  readFileSync(new URL('../../../../target/demo/demo.json', import.meta.url), 'utf8'),
);

test('sign in, machines, models, datasets, a CPU SFT run to completion, evals and settings', async ({
  page,
}) => {
  const failed = [];
  page.on('response', (r) => {
    if (r.url().includes('/api/') && r.status() >= 400)
      failed.push(`${r.request().method()} ${new URL(r.url()).pathname} -> ${r.status()}`);
  });
  page.on('pageerror', (e) => failed.push(`page error: ${e.message}`));
  const clean = () => expect(failed).toEqual([]);

  await test.step('sign in as the owner of this computer', async () => {
    await page.goto(demo.url);
    await expect(page.getByLabel('Project', { exact: true })).toHaveValue(demo.project);
    await page.getByRole('link', { name: 'Account' }).click();
    await expect(page.getByText('Owner of this computer')).toBeVisible();
    clean();
  });

  await test.step('machines: the local agent is online', async () => {
    await page.getByRole('link', { name: 'Machines', exact: true }).click();
    await expect(page.getByText('Online', { exact: true }).first()).toBeVisible();
    await page.locator(`a[href$="#/machines/${demo.node}"]`).click();
    await expect(page.getByRole('heading', { name: 'Hardware' })).toBeVisible();
    await expect(page.getByText('Last heard from')).toBeVisible();
    clean();
  });

  await test.step('models and datasets', async () => {
    await page.getByRole('link', { name: 'Model Registry' }).click();
    await page.getByRole('link', { name: 'tiny-llama' }).click();
    await expect(page.getByText('Ready').first()).toBeVisible();
    await page.getByRole('link', { name: 'Dataset Studio' }).click();
    await page
      .getByRole('link', { name: /sft\.messages\.v1/ })
      .first()
      .click();
    await expect(page.getByText(/Ready/).first()).toBeVisible();
    clean();
  });

  let run = '';
  await test.step('new-run wizard: SFT with LoRA on the main processor', async () => {
    await page.goto('/#/runs/new');
    const next = page.getByRole('button', { name: 'Next', exact: true });
    await page
      .getByRole('combobox', { name: 'Model', exact: true })
      .selectOption({ label: 'tiny-llama' });
    await page.getByLabel('Model version').selectOption(demo.model_version);
    await next.click();
    await page.getByRole('radio', { name: /Supervised fine-tuning/ }).check();
    const engine = page.getByRole('combobox', { name: 'Engine', exact: true });
    if (await engine.count()) {
      const trl = await engine
        .locator('option')
        .evaluateAll((opts) => opts.find((o) => o.value.startsWith('trl@'))?.value);
      await engine.selectOption(trl);
    }
    await page.getByLabel('How to update the model').selectOption('lora');
    await next.click();
    await page
      .getByRole('combobox', { name: 'Dataset', exact: true })
      .selectOption({ label: 'Dev seed sft.messages.v1' });
    await page.getByLabel('Dataset version').selectOption(demo.dataset_version);
    await next.click();
    await page.getByRole('combobox', { name: 'Machine', exact: true }).selectOption({ index: 1 });
    // TRL's SFT runs on up to 8 GPUs of one machine (its manifest's maxGpus).
    const gpus = page.getByLabel('Number of graphics processors');
    await expect(gpus).toHaveAttribute('max', '8');
    await gpus.fill('0');
    await next.click();
    await page.getByLabel('Settings level').selectOption('advanced');
    await page.getByRole('group', { name: 'budget' }).getByLabel('Max Steps').fill('40');
    await page.getByLabel('Logging Steps').fill('1');
    await page.getByLabel('Save Steps').fill('10');
    const heading = page
      .getByRole('region', { name: 'New training run' })
      .getByRole('heading', { level: 2 });
    for (let i = 0; i < 5 && (await heading.textContent()) !== 'Check and estimate'; i++)
      await next.click();
    await page.getByRole('button', { name: 'Check settings' }).click();
    await expect(page.getByText('These settings can start.')).toBeVisible({ timeout: 120_000 });
    await next.click();
    await page.getByLabel('Run name').fill('Demo CPU run');
    await page.getByRole('button', { name: 'Start training' }).click();
    await expect(page).toHaveURL(/#\/runs\/run_/, { timeout: 60_000 });
    run = /#\/runs\/([^/?]+)/.exec(page.url())[1];
    clean();
  });

  await test.step('run detail: live metrics, logs, checkpoints, completion', async () => {
    await page.getByRole('link', { name: 'Metrics', exact: true }).click();
    await expect(page.getByTestId('metric-latest')).toHaveText(/Latest value:/, {
      timeout: 300_000,
    });
    await expect(page.getByRole('status').filter({ hasText: /^Completed/ })).toBeVisible({
      timeout: 300_000,
    });
    await page.getByRole('link', { name: 'Logs', exact: true }).last().click();
    await expect(page.getByRole('region', { name: 'Run log' })).toContainText(/\S/);
    await page.getByRole('link', { name: 'Checkpoints', exact: true }).last().click();
    await expect(
      page.getByRole('button', { name: 'Promote to Model Registry' }).first(),
    ).toBeVisible();
    for (const tab of ['Overview', 'Timeline', 'Config', 'Resources']) {
      await page.getByRole('link', { name: tab, exact: true }).last().click();
      await expect(page.getByRole('region', { name: tab + ' view', exact: true })).toBeVisible();
    }
    await page.getByRole('link', { name: 'Training runs' }).click();
    await expect(page.locator(`a[href$="#/runs/${run}"]`)).toHaveText('Demo CPU run');
    clean();
  });

  await test.step('evals: a suite on the seeded eval.v1 data, then the base model on it', async () => {
    await page.getByRole('link', { name: 'Evaluation Lab' }).click();
    await page.getByRole('tab', { name: 'Benchmarks' }).click();
    await expect(page.getByRole('button', { name: 'Add benchmark' })).toBeVisible();
    await page.getByRole('tab', { name: 'Suites' }).click();
    await page.getByLabel('Name', { exact: true }).fill('demo-suite');
    await page
      .getByLabel('Test data (a dataset version or a benchmark version)')
      .fill(demo.eval_dataset_version);
    await page.getByRole('button', { name: 'Save suite' }).click();
    await page.getByLabel('Model version or checkpoint').fill(demo.model_version);
    await page.getByRole('button', { name: 'Evaluate', exact: true }).click();
    await page.getByRole('link', { name: 'Open the evaluation' }).click();
    await expect(page.getByText('Done', { exact: true })).toBeVisible({ timeout: 420_000 });
    await expect(page.getByRole('table')).toContainText('exact_match');
    // The evaluation is a run too, but not a training run.
    await page.getByRole('link', { name: 'Training runs' }).click();
    await expect(page.getByRole('link', { name: 'Demo CPU run' })).toBeVisible();
    await expect(page.getByRole('link', { name: /^eval / })).toHaveCount(0);
    clean();
  });

  await test.step('settings', async () => {
    await page.getByRole('link', { name: 'Settings' }).click();
    await expect(page.getByRole('heading', { name: 'Settings', level: 1 })).toBeVisible();
    // The radios are visually hidden inside their labels.
    await page.getByRole('radio', { name: 'Dark' }).check({ force: true });
    await expect(page.getByRole('radio', { name: 'Dark' })).toBeChecked();
    await page.getByRole('radio', { name: 'System' }).check({ force: true });
    clean();
  });
});
