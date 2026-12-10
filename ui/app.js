// Écran de licence de Tanzen Desktop (`/licence/`) : activation, installation et renouvellement.
// L'interface Tanzen (`/`) y renvoie tant que le poste n'est pas activé.
const { invoke } = window.__TAURI__.core;
const $ = (selector) => document.querySelector(selector);

const MODE = { notActivated: 'Non activé', active: 'Actif', readOnly: 'Lecture seule' };
const REASON = {
  offlineTooLong: "La licence n'a pas été renouvelée à temps. Connectez le poste à Internet, ou utilisez un code de renouvellement.",
  subscriptionEnded: "L'abonnement de l'organisation est échu. Renouvelez-le, puis renouvelez la licence du poste.",
  clockRollback: "L'horloge de Windows est revenue en arrière. Remettez la date et l'heure exactes, puis renouvelez la licence.",
  integrity: "Les fichiers de licence ont été modifiés en dehors de l'application. Renouvelez la licence pour rétablir le poste.",
  deactivated: 'Ce poste a été désactivé par votre organisation. Ses données restent consultables.',
};

function showAlert(message, ok = false) {
  const alert = $('#alert');
  alert.textContent = message;
  alert.classList.toggle('ok', ok);
  alert.hidden = !message;
}

function errorMessage(error) {
  return typeof error === 'object' && error && 'message' in error ? error.message : String(error);
}

function formatDate(seconds) {
  return new Date(seconds * 1000).toLocaleDateString('fr-FR', { day: 'numeric', month: 'long', year: 'numeric' });
}

function row(term, value) {
  const dt = document.createElement('dt');
  dt.textContent = term;
  const dd = document.createElement('dd');
  dd.textContent = value;
  return [dt, dd];
}

function render(status) {
  const card = $('#status');
  card.replaceChildren();
  const title = document.createElement('h2');
  title.textContent = 'Licence du poste ';
  const badge = document.createElement('span');
  badge.className = `badge ${status.mode}`;
  badge.textContent = MODE[status.mode];
  title.append(badge);
  card.append(title);

  if (status.reason) {
    const p = document.createElement('p');
    p.textContent = REASON[status.reason];
    card.append(p);
  }
  if (status.mode !== 'notActivated') {
    const list = document.createElement('dl');
    list.append(...row('Organisation', status.tenantName));
    list.append(...row('Offre', status.plan ?? '—'));
    list.append(...row('Poste', status.deviceId));
    list.append(...row('Hors ligne autorisé', `${status.offlineDays} jours`));
    list.append(...row('À renouveler avant le', `${formatDate(status.refreshBy)} (${status.daysLeft} j restants)`));
    card.append(list);
  }

  $('#activate').hidden = status.mode !== 'notActivated';
  $('#open-app').hidden = status.mode === 'notActivated';
  $('#renew').hidden = status.mode === 'notActivated' || status.reason === 'deactivated';
  $('#install').hidden = status.reason === 'deactivated';
}

async function refresh() {
  try {
    render(await invoke('license_status'));
  } catch (error) {
    showAlert(errorMessage(error));
  }
}

$('#activation-form').addEventListener('submit', async (event) => {
  event.preventDefault();
  try {
    const code = await invoke('activation_code', { name: $('#device-name').value });
    $('#activation-code textarea').value = code;
    $('#activation-code').hidden = false;
    showAlert('');
  } catch (error) {
    showAlert(errorMessage(error));
  }
});

$('#renewal-button').addEventListener('click', async () => {
  try {
    $('#renewal-code textarea').value = await invoke('renewal_code');
    $('#renewal-code').hidden = false;
  } catch (error) {
    showAlert(errorMessage(error));
  }
});

async function install(token) {
  try {
    render(await invoke('install_license', { token: token.trim() }));
    $('#license-input').value = '';
    showAlert('Licence installée.', true);
  } catch (error) {
    showAlert(errorMessage(error));
  }
}

$('#install-button').addEventListener('click', () => install($('#license-input').value));
$('#license-file').addEventListener('change', async (event) => {
  const file = event.target.files?.[0];
  if (file) await install(await file.text());
  event.target.value = '';
});

document.querySelectorAll('[data-copy]').forEach((button) => {
  button.addEventListener('click', async () => {
    await navigator.clipboard.writeText($(button.dataset.copy).value);
    button.textContent = 'Copié';
    setTimeout(() => { button.textContent = 'Copier le code'; }, 1500);
  });
});

(async () => {
  const info = await invoke('app_info');
  $('#version').textContent = `Version ${info.version}`;
  $('#footer').textContent = `Empreinte de la machine : ${info.fingerprint.slice(0, 16)}…`;
  if (!info.licenseKeysEmbedded) {
    showAlert("Cette version n'embarque aucune clé de vérification des licences (build de développement).");
  }
  await refresh();
})();
