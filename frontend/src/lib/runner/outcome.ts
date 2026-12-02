// Pure classification of one runner step. No I/O: the engine result and the script report go in,
// an honest outcome comes out.
//
//  - error         the request itself failed (connection refused, timeout, invalid URL, …); `error` is the real message
//  - failed        a script error occurred or at least one test failed
//  - passed        the request has tests and every one of them passed
//  - noAssertions  the request has NO tests: only the HTTP status is reported, it is never called "passed"

export type RunOutcome = 'passed' | 'failed' | 'error' | 'noAssertions';

export interface OutcomeInput {
  /** Engine response; `error` is set only when the request could not be completed. */
  response: { status: number; error?: string };
  tests: { name?: string; passed: boolean; skipped?: boolean; error?: string }[];
  scriptErrors: { source?: string; message: string }[];
}

export interface RunClassification {
  outcome: RunOutcome;
  testsPassed: number;
  testsTotal: number;
  error?: string;
}

export function classifyRun(i: OutcomeInput): RunClassification {
  const counted = i.tests.filter((t) => !t.skipped);
  const testsTotal = counted.length;
  const testsPassed = counted.filter((t) => t.passed).length;

  if (i.response.error) return { outcome: 'error', testsPassed, testsTotal, error: i.response.error };
  if (i.scriptErrors.length) return { outcome: 'failed', testsPassed, testsTotal, error: i.scriptErrors[0].message };
  if (testsTotal === 0) return { outcome: 'noAssertions', testsPassed, testsTotal };
  if (testsPassed < testsTotal) {
    const firstFail = counted.find((t) => !t.passed);
    return {
      outcome: 'failed',
      testsPassed,
      testsTotal,
      error: firstFail?.error ? `${firstFail.name ?? 'test'}: ${firstFail.error}` : `${testsTotal - testsPassed} of ${testsTotal} tests failed`
    };
  }
  return { outcome: 'passed', testsPassed, testsTotal };
}

export const OUTCOME_LABEL: Record<RunOutcome, string> = {
  passed: 'PASS',
  failed: 'FAIL',
  error: 'ERROR',
  noAssertions: 'NO ASSERTIONS'
};
