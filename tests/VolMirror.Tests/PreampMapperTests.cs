using System.Globalization;
using VolMirror;
using Xunit;

namespace VolMirror.Tests;

public class PreampMapperTests
{
    // The curve tests below were written against a -60 dB range; they test the
    // shape, not the default, so they keep it.
    private const double MinDb = -60.0;

    [Fact]
    public void DefaultRange_PutsHalfSliderAtMinus17_5Db()
    {
        Assert.Equal(-35.0, PreampMapper.DefaultMinDb);
        Assert.Equal("Preamp: -17.5 dB", PreampMapper.ToPreampLine(0.5, muted: false));
        Assert.Equal("Preamp: -0.7 dB", PreampMapper.ToPreampLine(0.98, muted: false));
    }

    [Fact]
    public void FullVolume_IsZeroGain()
    {
        Assert.Equal("Preamp: 0.0 dB", PreampMapper.ToPreampLine(1.0, muted: false, minDb: MinDb));
    }

    [Fact]
    public void HalfSlider_IsHalfTheRange()
    {
        Assert.Equal("Preamp: -30.0 dB", PreampMapper.ToPreampLine(0.5, muted: false, minDb: MinDb));
    }

    [Fact]
    public void EveryStepIsTheSameSize()
    {
        // The point of the whole curve. Windows' own taper gave 0.32 dB per 2% step
        // near the top and 2.1 dB near the bottom, so the top of the slider felt dead.
        double top    = PreampMapper.ScalarToDb(1.00, MinDb) - PreampMapper.ScalarToDb(0.98, MinDb);
        double middle = PreampMapper.ScalarToDb(0.52, MinDb) - PreampMapper.ScalarToDb(0.50, MinDb);
        double bottom = PreampMapper.ScalarToDb(0.12, MinDb) - PreampMapper.ScalarToDb(0.10, MinDb);

        Assert.Equal(1.2, top, precision: 6);
        Assert.Equal(1.2, middle, precision: 6);
        Assert.Equal(1.2, bottom, precision: 6);
    }

    [Fact]
    public void EveryTwoPercentStepChangesTheLine()
    {
        // The symptom Viktor reported: most presses produced no change at all.
        var seen = new HashSet<string>();
        for (int i = 0; i <= 50; i++)
            seen.Add(PreampMapper.ToPreampLine(i / 50.0, muted: false, minDb: MinDb));

        Assert.Equal(51, seen.Count);
    }

    [Fact]
    public void Muted_IsSilence()
    {
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(0.7, muted: true, minDb: MinDb));
    }

    [Fact]
    public void Muted_WinsOverFullVolume()
    {
        // Windows reports mute independently of level; mute must not be inferred
        // from level == 0, and level must not override mute.
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(1.0, muted: true, minDb: MinDb));
    }

    [Fact]
    public void BottomOfSlider_IsSilence()
    {
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(0.0, muted: false, minDb: MinDb));
    }

    [Fact]
    public void OutOfRangeScalar_IsClamped()
    {
        Assert.Equal("Preamp: 0.0 dB", PreampMapper.ToPreampLine(1.5, muted: false, minDb: MinDb));
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(-0.5, muted: false, minDb: MinDb));
    }

    [Fact]
    public void NaN_IsTreatedAsSilence()
    {
        // Math.Clamp propagates NaN, which would emit "Preamp: NaN dB" - a line
        // Equalizer APO cannot parse. A failed COM read can produce this.
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(double.NaN, muted: false, minDb: MinDb));
    }

    [Fact]
    public void CustomMinDb_ChangesTheRange()
    {
        Assert.Equal("Preamp: -20.0 dB", PreampMapper.ToPreampLine(0.5, muted: false, minDb: -40.0));
    }

    [Fact]
    public void UsesInvariantCulture_EvenUnderSwedishLocale()
    {
        // The machine runs sv-SE, where the default decimal separator is a comma.
        // Equalizer APO would not parse "Preamp: -10,8 dB".
        var original = CultureInfo.CurrentCulture;
        try
        {
            CultureInfo.CurrentCulture = new CultureInfo("sv-SE");
            Assert.Equal("Preamp: -27.0 dB", PreampMapper.ToPreampLine(0.55, muted: false, minDb: MinDb));
        }
        finally
        {
            CultureInfo.CurrentCulture = original;
        }
    }

    [Theory]
    [InlineData(double.NaN)]
    [InlineData(0.0)]
    [InlineData(-1.0)]
    [InlineData(double.NegativeInfinity)]
    public void ScalarToDb_SilentInputs_ReturnSilence(double scalar)
    {
        Assert.Equal(PreampMapper.SilenceDb, PreampMapper.ScalarToDb(scalar, MinDb));
    }

    [Theory]
    [InlineData(1.0)]
    [InlineData(2.0)]
    [InlineData(double.PositiveInfinity)]
    public void ScalarToDb_FullOrAbove_IsZero(double scalar)
    {
        Assert.Equal(0.0, PreampMapper.ScalarToDb(scalar, MinDb), precision: 9);
    }

    [Fact]
    public void ScalarToDb_IsLinearInTheSliderPosition()
    {
        Assert.Equal(-15.0, PreampMapper.ScalarToDb(0.75, MinDb), precision: 9);
        Assert.Equal(-54.0, PreampMapper.ScalarToDb(0.10, MinDb), precision: 9);
        Assert.Equal(-10.0, PreampMapper.ScalarToDb(0.5, minDb: -20.0), precision: 9);
    }

    [Fact]
    public void TinyNonZeroScalar_IsNearMinDb_NotSilence()
    {
        // Only exactly zero is silence; the first step above it sits at minDb.
        Assert.Equal("Preamp: -59.9 dB", PreampMapper.ToPreampLine(0.001, muted: false, minDb: MinDb));
    }

    [Fact]
    public void MinDbBelowSilence_IsClampedInTheLine()
    {
        // ScalarToDb itself does not clamp, but the line never goes below SilenceDb.
        Assert.Equal(-135.0, PreampMapper.ScalarToDb(0.1, minDb: -150.0), precision: 9);
        Assert.Equal("Preamp: -100.0 dB", PreampMapper.ToPreampLine(0.1, muted: false, minDb: -150.0));
    }

    [Fact]
    public void PositiveMinDb_NeverBoosts()
    {
        // A misconfigured positive minDb would amplify; the line caps gain at 0 dB.
        Assert.Equal("Preamp: 0.0 dB", PreampMapper.ToPreampLine(0.5, muted: false, minDb: 20.0));
    }

    [Fact]
    public void FloatSliderValues_FromCoreAudio_FormatToOneDecimal()
    {
        // EndpointWatcher hands over a float widened to double, which is never an
        // exact decimal; the line must still round cleanly.
        Assert.Equal("Preamp: -48.0 dB", PreampMapper.ToPreampLine(0.2f, muted: false, minDb: MinDb));
        Assert.Equal("Preamp: -1.2 dB", PreampMapper.ToPreampLine(0.98f, muted: false, minDb: MinDb));
    }
}
