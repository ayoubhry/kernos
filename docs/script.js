
    const menuButton = document.querySelector('.menu-toggle');
    const navLinks = document.querySelector('.navlinks');
    menuButton.addEventListener('click', () => {
      const open = navLinks.classList.toggle('open');
      menuButton.setAttribute('aria-expanded', String(open));
    });
    navLinks.querySelectorAll('a').forEach(link => link.addEventListener('click', () => {
      navLinks.classList.remove('open');
      menuButton.setAttribute('aria-expanded', 'false');
    }));
    document.querySelector('#copy-command')?.addEventListener('click', async (event) => {
      const commands = 'git clone https://github.com/ayoubhry/kernos.git\ncd kernos\ncargo run --release -p vmm-gui';
      const button = event.currentTarget;
      try {
        await navigator.clipboard.writeText(commands);
        button.textContent = 'Copié !';
        setTimeout(() => button.textContent = 'Copier les commandes', 1800);
      } catch {
        button.textContent = 'Copie indisponible';
        setTimeout(() => button.textContent = 'Copier les commandes', 1800);
      }
    });
  const v=document.querySelector('.pub');
if(v&&matchMedia('(prefers-reduced-motion: reduce)').matches){v.removeAttribute('autoplay');v.pause();}
