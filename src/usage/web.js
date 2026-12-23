// site and loginOnly are set by web.rs in WKContentWorld.defaultClientWorld.
try {
  const origin = 'https://' + site;
  const page = new URL(location.href);
  if (page.origin !== origin || page.username || page.password)
    return JSON.stringify({status: 403});
  const read = (path, headers = {}) => fetch(origin + path, {
    mode: 'same-origin', credentials: 'include', redirect: 'error', cache: 'no-store', headers
  });
  const isJSON = response => (response.headers.get('content-type') || '').includes('json');
  const failure = response => JSON.stringify({
    status: response.status === 200 ? 403 : response.status, retryAfter: response.headers.get('retry-after')
  });
  const claude = site === 'claude.ai';
  const initial = await read(claude ? '/api/organizations' : '/api/auth/session');
  if (!initial.ok || !isJSON(initial)) return failure(initial);
  const data = await initial.json();
  const authenticated = claude ? Array.isArray(data) && data.length > 0 : !!data?.accessToken;
  if (loginOnly || !authenticated) return JSON.stringify({authenticated, status: authenticated ? 200 : 401});
  let response, account, plan;
  if (claude) {
    const cookie = document.cookie.match(/(?:^|; *)lastActiveOrg=([^;]+)/);
    const active = cookie && decodeURIComponent(cookie[1]);
    const paid = org => org.capabilities?.some(c => ['claude_max','claude_pro'].includes(c));
    const org = data.find(o => o.uuid === active && paid(o)) || data.find(paid) ||
                data.find(o => o.uuid === active) || data[0];
    account = org.uuid;
    plan = org.capabilities?.includes('claude_max') ? 'max' : paid(org) ? 'pro' : null;
    response = await read('/api/organizations/' + encodeURIComponent(account) + '/usage');
  } else {
    account = data.account?.id;
    const headers = {Authorization: 'Bearer ' + data.accessToken};
    if (account) headers['ChatGPT-Account-Id'] = account;
    response = await read('/backend-api/wham/usage', headers);
  }
  if (!response.ok || !isJSON(response)) return failure(response);
  return JSON.stringify({status: 200, account, plan, body: await response.json()});
} catch {
  return JSON.stringify({status: 0});
}
