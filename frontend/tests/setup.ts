/**
 * The test environment: no studio runs beside the tests, and the modules under test tell it their language as soon as
 * they load, so every test that talks to the API installs the `FakeStudio` fetch itself.
 */
(globalThis as unknown as { IS_REACT_ACT_ENVIRONMENT: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

globalThis.fetch = (async () => new Response("{}", { status: 200, headers: { "content-type": "application/json" } })) as typeof fetch;
