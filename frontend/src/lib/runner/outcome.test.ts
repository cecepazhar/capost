import { describe, it, expect } from 'vitest';
import { classifyRun } from './outcome';

const ok = { status: 200 };

describe('classifyRun', () => {
  it('a 200 without tests is "noAssertions", never "passed"', () => {
    expect(classifyRun({ response: ok, tests: [], scriptErrors: [] }).outcome).toBe('noAssertions');
  });

  it('a 500 without tests is still only "noAssertions" (status is reported, not judged)', () => {
    expect(classifyRun({ response: { status: 500 }, tests: [], scriptErrors: [] }).outcome).toBe('noAssertions');
  });

  it('skipped tests do not count as assertions', () => {
    expect(classifyRun({ response: ok, tests: [{ passed: false, skipped: true }], scriptErrors: [] }).outcome).toBe('noAssertions');
  });

  it('all tests passing is "passed"', () => {
    const c = classifyRun({ response: ok, tests: [{ passed: true }, { passed: true }], scriptErrors: [] });
    expect(c).toMatchObject({ outcome: 'passed', testsPassed: 2, testsTotal: 2 });
  });

  it('a failing test is "failed" with its message', () => {
    const c = classifyRun({ response: ok, tests: [{ passed: true }, { name: 'status is 201', passed: false, error: 'expected 200 to equal 201' }], scriptErrors: [] });
    expect(c).toMatchObject({ outcome: 'failed', testsPassed: 1, testsTotal: 2 });
    expect(c.error).toBe('status is 201: expected 200 to equal 201');
  });

  it('a script error is "failed"', () => {
    const c = classifyRun({ response: ok, tests: [{ passed: true }], scriptErrors: [{ message: 'ReferenceError: x is not defined' }] });
    expect(c).toMatchObject({ outcome: 'failed', error: 'ReferenceError: x is not defined' });
  });

  it('an engine error keeps the real message and wins over everything else', () => {
    const real = 'error sending request for url (http://127.0.0.1:1/): client error (Connect): tcp connect error: Connection refused (os error 111)';
    const c = classifyRun({ response: { status: 0, error: real }, tests: [{ passed: true }], scriptErrors: [] });
    expect(c).toEqual({ outcome: 'error', testsPassed: 1, testsTotal: 1, error: real });
  });
});
