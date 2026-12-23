import { render, screen } from '@testing-library/react';
import { expect, it } from 'vitest';
import { Field } from '../../app/shared';
it('clears the Hub revision when switching the same form row to a machine ID', () => {
  const { rerender } = render(<Field label="Revision" name="revision" initial="main" />);
  rerender(<Field label="Machine ID" name="node" required={false} />);
  expect(screen.getByLabelText<HTMLInputElement>('Machine ID').value).toBe('');
});
