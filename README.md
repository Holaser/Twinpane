# Twinpane

Claude Desktop'ı Windows'ta birden çok pencerede, her birinde ayrı hesapla açar. Bir hesapta başladığın Code oturumunu öbür hesabında kaldığı yerden sürdürmeni sağlar.

*Twinpane runs several Claude Desktop windows side by side on Windows, each signed in to its own account, and lets you continue a Code session in another of your accounts. The interface is in Turkish.*

**[Twinpane.exe dosyasını indir](../../releases/latest)** ve çift tıkla. Kurulum ya da derleme gerekmez.

> Twinpane bağımsız bir projedir. Anthropic tarafından yapılmadı, onaylanmadı ve desteklenmiyor. "Claude", Anthropic'in markasıdır.

![Profiller: açık ve kapalı pencereler, kullanım yüzdeleri](docs/profiller.png)

## Neler yapar

- **Ayrı pencereler.** Kişisel, iş ve okul hesapların aynı anda açık durur. Her profilin girişi ve ayarları ayrıdır.
- **Oturum aktarma.** Code oturumunu öbür hesabının listesine ekler. Orada devam edersen hangi kopyanın güncel olduğunu gösterir ve geridekini günceller.
- **Geri alma.** Aktarmadan önceki kayıtlar yedeklenir; son işlem menüden geri alınır.
- **Kayıp oturumlar.** Bilgisayarda duran ama hiçbir listede görünmeyen konuşmaları bulur.
- **Okuma, arama ve adlandırma.** Oturumun içine bakabilir, bütün konuşmalarda arayabilir, adını değiştirebilirsin.
- **Başka bilgisayara taşıma.** Oturumu bir dosyaya kaydeder, öbür bilgisayarda içeri alır.
- **Taşınan proje klasörü.** Yeri değişen klasörün oturumlarını yeni yerine bağlar.
- **Kullanım yüzdeleri.** 5 saatlik ve haftalık kullanımı, Claude Desktop'ın bilgisayara yazdığı kadarıyla gösterir.
- **Güncellemeden sonra.** Claude güncellenirken kapanan profil pencerelerini yeniden açar.

| Aktarım | Oturumun içi |
|---|---|
| ![Aktarım sekmesi, koyu tema](docs/aktarim.png) | ![Okuma penceresi](docs/okuma.png) |

## Kurulum

Program hazır gelir; tek dosyadır. Windows 10 ya da 11 yeterli. Twinpane, Claude Desktop'ın pencerelerini yönettiği için o da bilgisayarda kurulu olmalı ([claude.ai/download](https://claude.ai/download)).

1. Claude Desktop'ta giriş yap ve Code bölümünde en az bir oturum başlat.
2. [Sürümler](../../releases) sayfasından `Twinpane.exe` dosyasını indir, kalıcı duracağı bir klasöre koy ve çift tıkla.
3. **Yeni profil**'e bas, ad ver. Açılan pencerede öbür hesabınla giriş yap.

Dosya imzalı olmadığı için Windows ilk açılışta "Windows kişisel bilgisayarınızı korudu" diyebilir. İndirdiğin dosyanın sürüm sayfasındakiyle aynı olduğunu şöyle denetleyebilirsin:

```powershell
Get-FileHash .\Twinpane.exe
```

## Bilmen gerekenler

- **Profilde giriş.** E-posta koduyla giriş her zaman çalışır. "Google ile devam et" için Windows'ta Claude bağlantılarını Twinpane'in açması gerekir: menüden **Google ile giriş**. Bu seçimi yalnızca sen yapabilirsin.
- **Açık pencereler.** Claude Desktop açık hesabın kayıtlarını sürekli yazar. Bu yüzden o hesaba yapılan işlem sıraya girer ve pencere tamamen kapanınca uygulanır.
- **Aynı hesabı iki pencerede açma** ve Claude Desktop'ta **çıkış yapma**. Hesap değiştirmek için ayrı profil kullan.
- **Yalnızca kendi hesapların için.** Hesaplarını kullanırken Anthropic'in koşulları geçerlidir. Twinpane limitleri değiştirmez ve kendiliğinden hesap değiştirmez.
- **Claude Desktop değişebilir.** Twinpane onun belgelenmemiş dosyalarına dayanır; bir güncelleme bazı özellikleri bozabilir.

## Gizlilik ve güvenlik

- Twinpane internete bağlanmaz ve veri toplamaz.
- Giriş bilgilerini kullanmaz ve kaydetmez. `config.json` dosyasından yalnızca hesap kimliğini alır.
- Oturum dosyasında (`.twinpane`) konuşmada geçen her şey vardır; şifre yazdıysan o da içindedir. Yalnızca güvendiğin kişiyle paylaş ve yalnızca güvendiğin birinden gelen dosyayı içeri al.
- Ayarlar, yedekler ve günlük `%LOCALAPPDATA%\ClaudeProfiller`, profiller `%USERPROFILE%\ClaudeProfiller` klasöründedir. Hata bildirirken yedekleri paylaşma; günlükte profil ve hesaplara verdiğin adlar geçebilir.

Güvenlik açığını herkese açık bir kayıt yerine deponun **Security** sekmesinden özel olarak bildir.

## Kaldırma

1. Google ile girişi açtıysan Windows ayarlarında Claude bağlantılarını yeniden Claude'a ver.
2. Profilleri Twinpane'den, **Klasörünü de sil** ile kaldır. Profil klasörlerini elle silme: içlerinde ana Claude listene giden bir bağlantı vardır.
3. Menüden çıkıp `Twinpane.exe` dosyasını sil.

## Geliştiriciler için derleme

Yalnızca kodu değiştirmek isteyenler içindir; kullanmak için gerekmez. [Rust](https://rustup.rs) (1.95 ve üstü, MSVC) ve Visual Studio 2022'nin "C++ ile masaüstü geliştirme" bölümü gerekir.

```powershell
.\build.bat
```

Testleri çalıştırır ve `dist\Twinpane.exe` dosyasını üretir. Testler geçici klasörlerde çalışır, gerçek hesaplarına dokunmaz.

## Lisans

Twinpane özgür yazılımdır: [GNU GPL 3](LICENSE) ya da sonraki bir sürümünün koşullarıyla kullanabilir, değiştirebilir ve dağıtabilirsin. Değiştirip dağıtırsan kaynağını da aynı lisansla açman gerekir. Hiçbir garanti verilmez.

Kullanılan paketlerin ve yazı tiplerinin lisansları: [UCUNCU-TARAF-LISANSLARI.txt](UCUNCU-TARAF-LISANSLARI.txt).
